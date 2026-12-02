use crate::{
    AGENT_ACTION, API_PORT_ENV, LOG_ENV, RUNNING_STATUS, Result, Settings, WORK_DIR, api_url,
    append_log, array, board, check, checks_script, env_path, get, lifecycle::AgentMode, log,
    log_path, out_log, run_is_live, scratch_nonce, send, text, wait,
};
use paperclip_flow::{
    cli, group,
    paperclip::{Client, issue, path_id},
    runfile::{self, RunFile},
};
use serde_json::{Value, json};
use std::{
    env, fmt, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus},
    thread,
    time::Duration,
};

const PAPERCLIP_VERSION: &str = include_str!("../../../checks/paperclip-version");
pub(super) const STARTS_FILE: &str = "starts";
pub(super) const SERVER_LOG: &str = "server";

pub(super) fn claim_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("claimed-{run}"))
}

#[derive(Debug)]
pub(super) struct BoardAdapterEnded {
    pub run: String,
    payload_started: bool,
}

impl fmt::Display for BoardAdapterEnded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let phase = if self.payload_started {
            "after the payload started"
        } else {
            "before the payload started"
        };
        write!(
            f,
            "OpenBoard worker for run {} ended {phase}; see {}",
            self.run,
            board::WORKER_LOG
        )
    }
}

impl std::error::Error for BoardAdapterEnded {}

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

    pub(super) fn pid(&self) -> u32 {
        self.0.id()
    }

    pub(super) fn try_wait(&mut self) -> Result<Option<ExitStatus>> {
        self.0.try_wait()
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

pub(super) struct Server<'a> {
    root: &'a Path,
    settings: Settings,
    child: Option<Process>,
    client: Client,
}

impl<'a> Server<'a> {
    pub(super) fn new(root: &'a Path, settings: Settings) -> Result<Self> {
        Ok(Self {
            root,
            settings,
            child: None,
            client: Client::new(&api_url(settings.api_port), None, None)?,
        })
    }

    pub(super) fn start(&mut self) -> Result<()> {
        check(
            self.child.is_none(),
            "scratch Paperclip is already owned by this check",
        )?;

        let out = append_log(out_log(self.root, SERVER_LOG))?;
        self.child = Some(Process::spawn(
            Command::new(checks_script())
                .arg("start")
                .stdout(out.try_clone()?)
                .stderr(out),
        )?);

        wait(60, "Paperclip startup", || {
            if self.child.as_mut().unwrap().0.try_wait()?.is_some() {
                return Err(io::Error::other(format!(
                    "Paperclip exited during startup; see {SERVER_LOG}.{}",
                    crate::LOG_EXTENSION
                )));
            }
            Ok(get(&self.client, "/api/health", false)
                .ok()
                .filter(|v| v["status"] == "ok" && v["startupRecovery"]["phase"] == "ready"))
        })?;
        check(
            get(&self.client, "/api/health", true)?["version"] == PAPERCLIP_VERSION.trim(),
            "unexpected Paperclip version",
        )?;
        self.listeners(false)
    }

    pub(super) fn stop(&mut self) -> Result<()> {
        if let Some(mut child) = self.child.take() {
            child.stop()?;
            let pid_path = env_path("STAGE0_PIDFILE")?;
            if fs::read_to_string(&pid_path).is_ok_and(|pid| pid.trim() == child.0.id().to_string())
            {
                fs::remove_file(pid_path)?;
            }
        }
        Ok(())
    }

    pub(super) fn listeners(&self, fake: bool) -> Result<()> {
        let server = self
            .child
            .as_ref()
            .ok_or_else(|| io::Error::other("missing server process"))?
            .0
            .id()
            .to_string();

        let pg = fs::read_to_string(env_path("STAGE0_POSTGRES_PIDFILE")?)?;
        let pg = pg
            .lines()
            .next()
            .ok_or_else(|| io::Error::other("missing scratch postgres pid"))?;

        let me = std::process::id().to_string();
        let mut expected = vec![
            (server.as_str(), self.settings.api_port),
            (pg, self.settings.postgres_port),
        ];
        if fake {
            expected.push((&me, self.settings.mcp_port));
        }

        verify_listeners(self.root, &expected)
    }
}

pub(super) fn verify_listeners(root: &Path, expected: &[(&str, u16)]) -> Result<()> {
    let output = Command::new("/usr/sbin/lsof")
        .args(["-nP", "-iTCP", "-sTCP:LISTEN"])
        .output()?;
    check(output.status.success(), "lsof could not inspect listeners")?;
    let output = String::from_utf8_lossy(&output.stdout);

    let mut out = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(out_log(root, "listeners"))?;
    let mut seen = vec![false; expected.len()];

    for line in output.lines() {
        let cells: Vec<_> = line.split_whitespace().collect();
        let Some(pid) = cells.get(1) else { continue };
        let Some(index) = expected
            .iter()
            .position(|(expected_pid, _)| pid == expected_pid)
        else {
            continue;
        };
        let port = expected[index].1;
        writeln!(out, "{line}")?;

        let address = cells
            .iter()
            .rev()
            .nth(1)
            .ok_or_else(|| io::Error::other("invalid lsof row"))?;
        check(
            *address == format!("127.0.0.1:{port}") || *address == format!("[::1]:{port}"),
            "scratch listener is not on its assigned loopback address",
        )?;
        seen[index] = true;
    }

    check(
        seen.into_iter().all(|found| found),
        "missing scratch listener evidence",
    )
}

pub(super) struct Fixture {
    pub(super) scratch: PathBuf,
    pub(super) settings: Settings,
    root: PathBuf,
    bin: PathBuf,
    agent_bin: PathBuf,
    company: String,
    pub(super) board: Client,
    pub(super) queue: Option<board::Queue>,
}

impl Fixture {
    pub(super) fn new(root: &Path, name: &str, settings: Settings) -> Result<Self> {
        let nonce = scratch_nonce().map_err(|_| io::Error::other("invalid clock"))?;
        let scratch = root.join(WORK_DIR).join(format!("{name}-{nonce}"));
        fs::create_dir(&scratch)?;

        let board = Client::new(&api_url(settings.api_port), None, None)?;
        let company = send(
            &board,
            "POST",
            "/api/companies",
            json!({"name":format!("stage0 {name} {nonce}")}),
        )?;

        let company = text(&company, "id")?;
        path_id(&company)?;
        let agent_bin = env::current_exe()?;
        let bin = agent_bin
            .parent()
            .ok_or_else(|| io::Error::other("missing bin directory"))?
            .to_path_buf();

        let queue = settings
            .board_port
            .map(|port| board::Queue::new(root, &scratch, port))
            .transpose()?;
        Ok(Self {
            scratch,
            settings,
            root: root.to_owned(),
            bin,
            agent_bin,
            company,
            board,
            queue,
        })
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
        let mut env =
            json!({(LOG_ENV):log_path()?,(API_PORT_ENV):self.settings.api_port.to_string()});
        if let Some(port) = self.settings.board_port {
            env[board::BOARD_PORT] = json!(port.to_string());
            env[board::AUTH_ROOT] = json!(board::auth_root(&self.root)?);
            env[board::TRANSCRIPT_ROOT] = json!(board::transcript_root(&self.root)?);
            env[board::FIXTURE_URL] =
                json!(env::var(board::FIXTURE_URL).map_err(io::Error::other)?);
            env[board::NODE_HOME] = json!(env_path(board::NODE_HOME)?);
            env[board::FIXTURE_ROOT] = json!(self.root);
        }

        let agent = send(
            &self.board,
            "POST",
            &format!("{}/agents", self.scope()),
            json!({
                "name":name,"adapterType":"process","adapterConfig":{
                    "command":self.bin.join("flow-wrap"),
                    "args":[cli::STATE_DIR, self.scratch, cli::TIME_LIMIT_SECS, limit.to_string(), cli::COMMAND_START,
                        self.agent_bin, AGENT_ACTION, mode.label(), self.scratch, config],
                    "cwd":self.scratch,"timeoutSec":660,"graceSec":1,
                    "env":env
                }
            }),
        )?;

        text(&agent, "id")
    }

    pub(super) fn issue(&self, agent: &str, title: &str) -> Result<String> {
        self.issue_with_queue(agent, title, self.queue.as_ref())
    }

    pub(super) fn issue_with_queue(
        &self,
        agent: &str,
        title: &str,
        queue: Option<&board::Queue>,
    ) -> Result<String> {
        let body = if queue.is_some() {
            // Do not wake the adapter until the Board task and issue link are ready.
            json!({"title":title,(issue::STATUS):"backlog"})
        } else {
            json!({"title":title,(issue::STATUS):issue::TODO,"assigneeAgentId":agent})
        };
        let issue = send(
            &self.board,
            "POST",
            &format!("{}/issues", self.scope()),
            body,
        )?;
        let id = text(&issue, "id")?;

        if let Some(queue) = queue {
            queue.enqueue(&id)?;
            send(
                &self.board,
                "PATCH",
                &format!("/api/issues/{}", path_id(&id)?),
                json!({(issue::STATUS):issue::TODO,"assigneeAgentId":agent}),
            )?;
        }
        Ok(id)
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
                    self.scratch.to_str().unwrap(),
                    cli::RUN,
                    cli::TICK_SECS,
                    &self.settings.tick_secs.to_string(),
                ])
                .stdout(out.try_clone()?)
                .stderr(out),
        )
    }

    pub(super) fn needs(&self, issue: &str, run: &str) -> Result<bool> {
        let output = Command::new(self.bin.join("flow-watchdog"))
            .env_clear()
            .arg(cli::STATE_DIR)
            .arg(&self.scratch)
            .arg(cli::LIST)
            .output()?;
        check(output.status.success(), "flow-watchdog list failed")?;
        let rows = String::from_utf8_lossy(&output.stdout);
        let found = rows
            .lines()
            .any(|row| row.contains(issue) && row.contains(run));
        if found {
            log(format!("flow-watchdog list: {rows}"))?;
        }
        Ok(found)
    }

    pub(super) fn starts(&self, run: &str) -> Result<usize> {
        match fs::read_to_string(self.scratch.join(STARTS_FILE)) {
            Ok(rows) => Ok(rows
                .lines()
                .filter(|l| l.split_whitespace().next() == Some(run))
                .count()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
            Err(e) => Err(e),
        }
    }

    pub(super) fn observe_starts(&self, issue: &str) -> Result<(usize, usize)> {
        let tick = self.settings.tick_secs;
        log(format!(
            "observing three {tick}s scheduler ticks after settlement"
        ))?;
        thread::sleep(Duration::from_secs(3 * tick));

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

    pub(super) fn active(&self, issue: &str) -> Result<RunFile> {
        let api = api_url(self.settings.api_port);
        wait(30, "wrapper process and checked-out agent", || {
            let rows = self.runs(issue, false)?;
            for row in &rows {
                let run = text(row, "id")?;
                let path = runfile::path(&self.scratch, &run)?;

                if row["status"] == RUNNING_STATUS
                    && claim_path(&self.scratch, &run).is_file()
                    && path.is_file()
                {
                    let file = RunFile::read(&path)?;
                    check(
                        file.issue_id == issue
                            && file.run_id == run
                            && file.api_url.starts_with(&api),
                        "unexpected run record identity",
                    )?;

                    log(format!(
                        "active {run} wrapper_pid={} pgid={} issue={issue}",
                        file.wrapper_pid, file.pgid
                    ))?;
                    return Ok(Some(file));
                }
            }

            if !rows.is_empty() && !rows.iter().any(run_is_live) {
                self.runs(issue, true)?;

                if self.settings.board_port.is_some() {
                    for row in &rows {
                        let run = text(row, "id")?;
                        if board::checked_out_path(&self.scratch, path_id(&run)?).try_exists()? {
                            let payload_started = claim_path(&self.scratch, &run).try_exists()?;
                            return Err(io::Error::other(BoardAdapterEnded {
                                run,
                                payload_started,
                            }));
                        }
                    }
                }

                return Err(io::Error::other(
                    "Paperclip adapter run ended before the command recorded checkout",
                ));
            }
            Ok(None)
        })
    }

    pub(super) fn cleanup(&self) -> Result<()> {
        let entries = match fs::read_dir(runfile::dir(&self.scratch)) {
            Ok(entries) => entries,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };

        let mut first_error = None;
        for entry in entries {
            let run = entry.and_then(|entry| {
                let path = entry.path();
                if runfile::is_active(&path) || runfile::is_settled(&path) {
                    RunFile::read(&path).map(Some)
                } else {
                    Ok(None)
                }
            });

            let run = match run {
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
