mod proxy;
mod server;
pub(crate) use server::Server;

use crate::{
    AGENT_ACTION, RUNNING_STATUS, Result, Settings, WORK_DIR, api_url, array, check, env_path, get,
    lifecycle::AgentMode, log, log_path, run_is_live, scan::RUN_LOG_EXTENSION, scratch_nonce, send,
    text, wait,
};
use paperclip_flow::{
    cli, group,
    paperclip::{Client, issue, path_id},
    runfile::{self, RunFile},
    scratch_git,
};
use serde_json::{Value, json};
use std::{
    env, fs, io,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    thread,
    time::Duration,
};

const PAPERCLIP_VERSION: &str = include_str!("../../../checks/paperclip-version");
/// The line that the boxed agent logs when it starts, which Paperclip keeps in the run's log.
pub(super) const START_MARK: &str = "stage0 command start";
pub(super) const SERVER_LOG: &str = "server";

pub(super) fn claim_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("claimed-{run}"))
}

/// The file that releases a held fixture command.
pub(super) fn finish_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("finish-{run}"))
}

fn git(dir: &Path, args: &[&str]) -> Result<()> {
    scratch_git::git(dir, args).map(drop)
}

/// The GitHub repo that the scratch work folder's origin names. Its own config sends the push
/// to a loopback git server, and a stand-in gh says that the owner may push to it (owner
/// decision m16), so each run pushes its branch there.
const SCRATCH_REPO: &str = "example/stage0-scratch";

/// A stand-in for gh that flow-wrap runs outside the box: its login token is a fixture, and that
/// login may push to SCRATCH_REPO. The loopback git server takes the push without a login.
fn fake_gh(root: &Path) -> Result<PathBuf> {
    let bin = root.join("gh-bin");
    fs::create_dir_all(&bin)?;
    let gh = bin.join("gh");
    fs::write(
        &gh,
        format!(
            "#!/bin/sh\ncase \"$*\" in\n'auth token --hostname github.com') echo fixture-stage0-token ;;\n'api repos/{SCRATCH_REPO} --jq .permissions.push') echo true ;;\n*) exit 1 ;;\nesac\n"
        ),
    )?;
    fs::set_permissions(&gh, fs::Permissions::from_mode(0o700))?;
    Ok(bin)
}

pub(super) fn terminate(pid: i32, signal: i32) -> Result<()> {
    check(pid > 1, "refusing to signal an invalid pid")?;
    // SAFETY: These PIDs belong to children of this driver or to its scratch run file.
    if unsafe { libc::kill(pid, signal) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

pub(super) struct Process(Child);

impl Process {
    pub(super) fn spawn(command: &mut Command) -> Result<Self> {
        command.spawn().map(Self)
    }

    pub(super) fn stop(&mut self) -> Result<()> {
        if self.0.try_wait()?.is_some() {
            return Ok(());
        }
        terminate(self.0.id() as i32, libc::SIGTERM)?;
        wait(45, "scratch process stop", || self.0.try_wait()).map(|_| ())
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if self.stop().is_err() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// `scratch` is Paperclip's work folder, the trusted clone: flow-wrap copies it into the run
/// folder for each run, and the boxed agent reads and writes only its copy (owner decision m13).
/// `flow_state` is Flow's state folder beside it, which the agent cannot reach.
pub(super) struct Fixture {
    pub(super) scratch: PathBuf,
    pub(super) flow_state: PathBuf,
    proxy: proxy::Proxy,
    _remote: Process,
    pub(super) settings: Settings,
    bin: PathBuf,
    agent_bin: PathBuf,
    /// The stand-in gh, first on flow-wrap's PATH.
    gh_bin: PathBuf,
    company: String,
    project: String,
    pub(super) board: Client,
}

impl Fixture {
    pub(super) fn new(root: &Path, name: &str, settings: Settings) -> Result<Self> {
        let nonce = scratch_nonce().map_err(|_| io::Error::other("invalid clock"))?;
        let scratch = root.join(WORK_DIR).join(format!("{name}-{nonce}"));
        let flow_state = root.join(WORK_DIR).join(format!("{name}-{nonce}-state"));
        fs::create_dir_all(root.join(WORK_DIR))?;
        fs::create_dir(&scratch)?;
        fs::create_dir(&flow_state)?;

        // flow-wrap starts an agent only in a full git clone with a commit, and Paperclip checks
        // the repo.
        git(&scratch, &["init", "-q"])?;
        git(
            &scratch,
            &["commit", "-q", "--allow-empty", "-m", "scratch"],
        )?;
        let proxy = proxy::Proxy::start(settings.api_port)?;

        // Each run pushes its branch to origin (owner decision m15), a GitHub repo whose URL the
        // clone's own config sends to a git server on a loopback port that the push profile allows.
        let remote_root = root.join(WORK_DIR).join(format!("{name}-{nonce}-remote"));
        fs::create_dir(&remote_root)?;
        let (daemon, remote_port) = scratch_git::daemon(&remote_root)?;
        let _remote = Process(daemon);
        git(
            &remote_root,
            &["init", "-q", "--bare", &format!("{SCRATCH_REPO}.git")],
        )?;
        let origin = format!("https://github.com/{SCRATCH_REPO}.git");
        git(&scratch, &["remote", "add", "origin", &origin])?;
        let route = format!("url.git://127.0.0.1:{remote_port}/.insteadOf");
        git(&scratch, &["config", &route, "https://github.com/"])?;
        let gh_bin = fake_gh(&root.join(WORK_DIR).join(format!("{name}-{nonce}-gh")))?;

        let board = Client::new(&api_url(settings.api_port), None, None)?;
        let company = send(
            &board,
            "POST",
            "/api/companies",
            json!({"name":format!("stage0 {name} {nonce}")}),
        )?;

        let company = text(&company, "id")?;
        path_id(&company)?;
        let project = send(
            &board,
            "POST",
            &format!("/api/companies/{company}/projects"),
            json!({"name": "Stage 0 scratch", "workspace": {
                "name": "Stage 0 local workspace", "cwd": scratch, "isPrimary": true,
            }}),
        )?;
        let project = text(&project, "id")?;
        path_id(&project)?;

        let config = json!({
            "project_id": project, "repo": SCRATCH_REPO, "base_branch": "main",
            "paperclip_web_url": api_url(settings.api_port),
            "tree_task_limit": 2,
            "agent_api_url": proxy.url,
            "publish_loopback_port": remote_port,
        })
        .to_string();
        // The boxed tree lead reads the one in its copy, because it cannot reach Flow's state.
        fs::write(flow_state.join("config.json"), &config)?;
        scratch_git::commit_file(&scratch, "config.json", config.as_bytes())?;

        let bin = env::current_exe()?
            .parent()
            .ok_or_else(|| io::Error::other("missing bin directory"))?
            .to_path_buf();
        let agent_bin = boxed_agent(root)?;

        Ok(Self {
            scratch,
            flow_state,
            proxy,
            _remote,
            settings,
            bin,
            agent_bin,
            gh_bin,
            company,
            project,
            board,
        })
    }

    pub(super) fn proxy_port(&self) -> u16 {
        self.proxy.port
    }

    pub(super) fn company_id(&self) -> &str {
        &self.company
    }

    pub(super) fn scope(&self) -> String {
        format!("/api/companies/{}", self.company)
    }

    pub(super) fn agent(
        &self,
        name: &str,
        mode: AgentMode,
        limit: u64,
        config: &str,
    ) -> Result<String> {
        let agent = send(
            &self.board,
            "POST",
            &format!("{}/agents", self.scope()),
            json!({
                "name":name,"adapterType":"process","adapterConfig":{
                    "command":self.bin.join("flow-wrap"),
                    "args":[cli::STATE_DIR, self.flow_state, cli::TIME_LIMIT_SECS, limit.to_string(), cli::COMMAND_START,
                        self.agent_bin, AGENT_ACTION, mode.label(), config],
                    "cwd":self.scratch,"timeoutSec":660,"graceSec":1,
                    "env":{"PATH": format!("{}:/usr/bin:/bin:/usr/sbin:/sbin", self.gh_bin.display())}
                }
            }),
        )?;

        text(&agent, "id")
    }

    pub(super) fn issue(&self, agent: &str, title: &str) -> Result<String> {
        let issue = send(
            &self.board,
            "POST",
            &format!("{}/issues", self.scope()),
            json!({"title":title,(issue::STATUS):issue::TODO,"assigneeAgentId":agent,"projectId":self.project}),
        )?;
        text(&issue, "id")
    }

    pub(super) fn runs(&self, issue: &str, record: bool) -> Result<Vec<Value>> {
        let rows = get(
            &self.board,
            &format!("{}/heartbeat-runs?issueId={issue}", self.scope()),
            record,
        )?;

        Ok(array(&rows)?
            .iter()
            .filter(|v| {
                v["issueId"] == issue
                    || v["contextSnapshot"]["issueId"] == issue
                    || v["contextSnapshot"]["taskId"] == issue
            })
            .cloned()
            .collect())
    }

    pub(super) fn watchdog(&self) -> Result<Process> {
        let out = fs::OpenOptions::new().append(true).open(log_path()?)?;

        Process::spawn(
            Command::new(self.bin.join("flow-watchdog"))
                .env_clear()
                .args([
                    cli::STATE_DIR,
                    self.flow_state.to_str().unwrap(),
                    cli::RUN,
                    cli::TICK_SECS,
                    &self.settings.tick_secs.to_string(),
                ])
                .stdout(out.try_clone()?)
                .stderr(out),
        )
    }

    pub(super) fn needs(&self, issue: &str, run: &str, kind: Option<&str>) -> Result<bool> {
        let output = Command::new(self.bin.join("flow-watchdog"))
            .env_clear()
            .arg(cli::STATE_DIR)
            .arg(&self.flow_state)
            .arg(cli::LIST)
            .output()?;

        check(output.status.success(), "flow-watchdog list failed")?;
        let rows = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;

        for line in rows.lines() {
            let row: Value = serde_json::from_str(line).map_err(io::Error::other)?;
            if row["issue_id"] == issue
                && row["run_id"] == run
                && kind.is_none_or(|kind| row["kind"] == kind)
            {
                log(format!("flow-watchdog list: {row}"))?;
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub(super) fn settled(&self, run: &str) -> Result<Option<Value>> {
        runfile::read_settled(&runfile::path(&self.flow_state, run)?)
    }

    /// The agent's copy of the scratch work folder for `run`, while the run is live.
    pub(super) fn copy(&self, run: &str) -> Result<PathBuf> {
        Ok(runfile::home_copy(&runfile::home(&self.flow_state, run)?))
    }

    /// How often the command of `run` started, from the start lines that Paperclip kept in the
    /// run's log; the agent's copy is gone once the run settles.
    pub(super) fn starts(&self, run: &str) -> Result<usize> {
        // Paperclip keeps the log of a run in run-logs/<company>/<agent>/<run>.ndjson.
        let company = env_path("RUN_LOG_BASE_PATH")?.join(&self.company);
        let agents = match fs::read_dir(company) {
            Ok(agents) => agents,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(0),
            Err(e) => return Err(e),
        };

        let mark = format!("{START_MARK} {run}");
        let mut starts = 0;
        for agent in agents {
            match fs::read_to_string(agent?.path().join(run).with_extension(RUN_LOG_EXTENSION)) {
                Ok(rows) => starts += rows.matches(&mark).count(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }

        Ok(starts)
    }

    pub(super) fn observation_secs(&self) -> u64 {
        3 * self.settings.tick_secs
    }

    pub(super) fn observe_starts(&self, issue: &str) -> Result<(usize, usize)> {
        let tick = self.settings.tick_secs;
        log(format!(
            "observing three {tick}s scheduler ticks after settlement"
        ))?;
        thread::sleep(Duration::from_secs(self.observation_secs()));

        self.start_counts(issue, true)
    }

    pub(super) fn start_counts(&self, issue: &str, record: bool) -> Result<(usize, usize)> {
        let rows = self.runs(issue, record)?;
        let mut starts = 0;
        for row in &rows {
            starts += self.starts(&text(row, "id")?)?;
        }
        if record {
            log(format!(
                "issue {issue}: command starts={starts}, run rows={}",
                rows.len()
            ))?;
        }
        Ok((starts, rows.len()))
    }

    pub(super) fn read_run_record(&self, path: &Path, issue: &str, run: &str) -> Result<RunFile> {
        let file = RunFile::read(path)?;
        check(
            file.issue_id == issue,
            "Paperclip run record has the wrong issue ID",
        )?;
        check(
            file.run_id == run,
            "Paperclip run record has the wrong run ID",
        )?;
        check(
            file.api_url.starts_with(&api_url(self.settings.api_port)),
            "Paperclip run record API URL does not match the scratch API",
        )?;
        Ok(file)
    }

    pub(super) fn active(&self, issue: &str) -> Result<RunFile> {
        wait(30, "wrapper process and checked-out agent", || {
            let rows = self.runs(issue, false)?;
            for row in &rows {
                let run = text(row, "id")?;
                let path = runfile::path(&self.flow_state, &run)?;

                if row["status"] == RUNNING_STATUS
                    && claim_path(&self.copy(&run)?, &run).is_file()
                    && path.is_file()
                {
                    let file = self.read_run_record(&path, issue, &run)?;

                    log(format!(
                        "active {run} wrapper_pid={} pgid={} issue={issue}",
                        file.wrapper_pid, file.pgid
                    ))?;
                    return Ok(Some(file));
                }
            }

            if !rows.is_empty() && !rows.iter().any(run_is_live) {
                self.runs(issue, true)?;

                return Err(io::Error::other(
                    "Paperclip adapter run ended before the command recorded checkout",
                ));
            }
            Ok(None)
        })
    }

    pub(super) fn cleanup(&self) -> Result<()> {
        let entries = match fs::read_dir(runfile::dir(&self.flow_state)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };

        let mut first_error = None;
        for entry in entries {
            let run = entry.and_then(|entry| {
                let path = entry.path();
                if !runfile::is_active(&path) {
                    return Ok(None);
                }

                let guard = runfile::LockedRun::acquire(path)?;
                if guard.settled()?.is_some() {
                    return Ok(None);
                }
                Ok(guard
                    .verified_active(&self.flow_state)?
                    .map(|(run, _)| (run, guard)))
            });

            let (run, _guard) = match run {
                Ok(Some(run)) => run,
                Ok(None) => continue,
                Err(e) => {
                    first_error.get_or_insert(e);
                    continue;
                }
            };

            if let Err(e) = cleanup_wrapper(&run) {
                first_error.get_or_insert(e);
            }
            if let Err(e) = cleanup_group(&run) {
                first_error.get_or_insert(e);
            }
        }
        first_error.map_or(Ok(()), Err)
    }

    pub(super) fn state(&self, issue: &str, record: bool) -> Result<Value> {
        get(&self.board, &format!("/api/issues/{issue}"), record)
    }

    pub(super) fn comments(&self, issue: &str, record: bool) -> Result<Value> {
        get(
            &self.board,
            &format!("/api/issues/{issue}/comments"),
            record,
        )
    }
}

/// The agent runs inside the profile, which reads programs only from the system and the owner's
/// CLI folders. Paperclip's HOME is the scratch `home`, so the driver copies itself to
/// `home/.local/bin`, where the boxed agent can run it.
fn boxed_agent(root: &Path) -> Result<PathBuf> {
    let bin = root.join("home/.local/bin");
    fs::create_dir_all(&bin)?;
    let agent = bin.join("stage0");
    let temp = bin.join(format!(".stage0.{}", std::process::id()));
    fs::copy(env::current_exe()?, &temp)?;
    fs::rename(temp, &agent)?;
    Ok(agent)
}

fn cleanup_wrapper(run: &RunFile) -> Result<()> {
    if wrapper_proven(run)? {
        terminate(run.wrapper_pid, libc::SIGKILL)?;
    }
    Ok(())
}

fn cleanup_group(run: &RunFile) -> Result<()> {
    if group_gone(run.pgid)? {
        return Ok(());
    }
    let _ = group::stop_verified(run.pgid, &run.group_members)?;
    wait(10, "scratch agent group cleanup", || {
        Ok(group_gone(run.pgid)?.then_some(()))
    })
}

pub(super) fn group_gone(pgid: i32) -> Result<bool> {
    check(pgid > 1, "invalid scratch group")?;
    // SAFETY: Signal 0 only probes for a process group.
    let r = unsafe { libc::kill(-pgid, 0) };
    if r == 0 {
        return Ok(false);
    }
    let error = io::Error::last_os_error();
    if error.raw_os_error() == Some(libc::ESRCH) {
        Ok(true)
    } else {
        Err(error)
    }
}

pub(super) fn wrapper_proven(file: &RunFile) -> Result<bool> {
    Ok(group::identity(file.wrapper_pid)?
        .is_some_and(|m| Some(m.start_marker) == file.wrapper_start_marker))
}
