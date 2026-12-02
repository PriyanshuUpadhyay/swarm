use crate::{
    API_PORT_ENV, LOG_ENV, Result, api_url, check, checks_script, env_path,
    fixture::{Fixture, Process, verify_listeners},
    lifecycle::AgentMode,
    log, out_log, port, text, wait,
};
use paperclip_flow::{
    paperclip::{Client, Response, adapter_env, path_id},
    runfile::RunFile,
};
use serde_json::{Value, json};
use std::{
    env, fs,
    hash::{DefaultHasher, Hasher},
    io::{self, Write},
    net::TcpStream,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};

pub(super) const BOARD_ACTION: &str = "board-payload";
pub(super) const NODE_HOME: &str = "STAGE0_NODE_HOME";
pub(super) const BOARD_PORT: &str = "STAGE0_SPARE_PORT";
pub(super) const FIXTURE_URL: &str = "STAGE0_BOARD_URL";
const BOARD_VERSIONS: &str = include_str!("../../../checks/board-versions");
pub(super) const WORKER: &str = "stage0-worker";
const TOKEN: &str = "BOARD_TOKEN";
const TOKEN_CHECK: &str = "STAGE0_BOARD_TOKEN_CHECK";
pub(super) const AUTH_DIR: &str = "board-auth";
pub(super) const CLI_LOG: &str = "queue-cli.out";
pub(super) const WORKER_LOG: &str = "board-worker.log";
pub(super) const SERVER_LOG: &str = "board-server";
pub(super) const TOKEN_FILE: &str = ".config/openboard/agent.json";
const URL: &str = "BOARD_URL";
const PROFILE: &str = "BOARD_PROFILE";
const BIN: &str = "board-bin";
const CHANNEL: &str = "dev";
const LEASE: &str = "30s";
const CLI_WAIT: u64 = 10;

pub(super) struct Queue {
    process: Process,
    root: PathBuf,
    scratch: PathBuf,
}

pub(super) struct Observer {
    client: Client,
    task: String,
    path: String,
}

impl Observer {
    fn new(port: u16, token: &str, task: String) -> Result<Self> {
        let origin = api_url(port);
        let url = board_url()?;
        let path = url
            .strip_prefix(&origin)
            .filter(|path| path.starts_with("/api/"))
            .ok_or_else(|| io::Error::other("OpenBoard URL does not match the scratch listener"))?;
        Ok(Self {
            client: Client::new(&origin, Some(token), None)?,
            task,
            path: path.to_owned(),
        })
    }

    pub(super) fn claim(&self, lease: u64) -> Result<Response> {
        self.client.request(
            "POST",
            &format!("{}/tasks/{}/claim", self.path, self.task),
            Some(&json!({"lease": lease})),
            &[],
        )
    }

    pub(super) fn task(&self) -> Result<Value> {
        let message = self
            .client
            .request(
                "GET",
                &format!("{}/messages/{}", self.path, self.task),
                None,
                &[],
            )?
            .require_success()?;
        check(
            message["message"]["id"] == self.task,
            "wrong OpenBoard task",
        )?;
        Ok(message["message"]["task"].clone())
    }
}

fn board_url() -> Result<String> {
    crate::setting(FIXTURE_URL)
}

fn vb(root: &Path) -> PathBuf {
    root.join(BIN).join("node_modules/.bin/vb")
}

fn invoke(scratch: &Path, label: &str, command: &mut Command) -> Result<String> {
    let path = scratch.join(CLI_LOG);
    let stdout = scratch.join("last-cli-stdout");
    let mut log = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)?;
    writeln!(log, "\n{label} stderr:")?;
    let mut child = Process::spawn(
        command
            .stdout(fs::File::create(&stdout)?)
            .stderr(log.try_clone()?),
    )?;
    let status = wait(CLI_WAIT, label, || child.try_wait());
    drop(child);

    let output = fs::read(&stdout)?;
    writeln!(log, "\n{label} stdout:")?;
    log.write_all(&output)?;
    fs::remove_file(stdout)?;
    let status = status?;
    check(
        status.success(),
        &format!("{label} failed ({status}); see {}", path.display()),
    )?;
    String::from_utf8(output).map_err(io::Error::other)
}

fn start_process(root: &Path, port: u16) -> Result<Process> {
    let out = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(out_log(root, SERVER_LOG))?;
    let mut process = Process::spawn(
        Command::new(checks_script())
            .arg("start-board")
            .stdout(out.try_clone()?)
            .stderr(out),
    )?;
    let addr = ([127, 0, 0, 1], port).into();
    wait(20, "OpenBoard startup", || {
        check(
            process.try_wait()?.is_none(),
            "OpenBoard exited; see board-server.log",
        )?;
        Ok(
            TcpStream::connect_timeout(&addr, Duration::from_millis(250))
                .is_ok()
                .then_some(()),
        )
    })?;
    verify_listeners(root, &[(&process.pid().to_string(), port)])?;
    Ok(process)
}

impl Queue {
    pub(super) fn new(root: &Path, scratch: &Path, port: u16) -> Result<Self> {
        let queue = Self {
            process: start_process(root, port)?,
            root: root.to_path_buf(),
            scratch: scratch.to_path_buf(),
        };
        let mut versions = BOARD_VERSIONS.split_ascii_whitespace();
        let ob_version = versions
            .next()
            .ok_or_else(|| io::Error::other("missing OpenBoard version pin"))?;
        let vb_version = versions
            .next()
            .ok_or_else(|| io::Error::other("missing vb version pin"))?;
        let ob = queue.admin(&["--version"])?;
        check(
            ob.trim() == format!("ob {ob_version}"),
            "unexpected OpenBoard version",
        )?;
        let version = invoke(
            scratch,
            "vb version",
            Command::new(checks_script()).arg("board-version"),
        )?;
        check(version.trim() == vb_version, "unexpected vb version")?;
        log(format!(
            "OpenBoard {ob_version} and vb {vb_version} on {}",
            board_url()?
        ))?;

        let name = text(
            &serde_json::from_str(&queue.admin(&["whoami", "--json"])?)?,
            "kind",
        )?;
        check(
            name == "person",
            "OpenBoard local owner authorization failed",
        )?;
        queue.provision(scratch, WORKER)?;
        Ok(queue)
    }

    fn provision(&self, scratch: &Path, profile: &str) -> Result<String> {
        let home = worker_home(&self.root, scratch)?;
        fs::create_dir_all(&home)?;
        let secret = home.join(format!("{profile}.secret"));
        let secret_arg = secret
            .to_str()
            .ok_or_else(|| io::Error::other("invalid scratch path"))?;
        let name = self
            .scratch
            .file_name()
            .and_then(|p| p.to_str())
            .ok_or_else(|| io::Error::other("invalid scratch name"))?;
        let connection_name = format!("{name}-{profile}");
        self.admin(&[
            "connections",
            "create",
            &connection_name,
            "--can",
            "dev=read,post,label",
            "--profiles",
            profile,
            "--secret-file",
            secret_arg,
        ])?;
        let connected = invoke(
            scratch,
            "OpenBoard worker setup",
            Command::new(checks_script())
                .arg("board-worker")
                .arg(&home)
                .args([
                    "connect",
                    &board_url()?,
                    "--as",
                    profile,
                    "--secret-file",
                    secret_arg,
                ]),
        );
        let removed = fs::remove_file(&secret);
        connected?;
        removed?;
        read_token(&home.join(TOKEN_FILE))
    }

    fn admin(&self, args: &[&str]) -> Result<String> {
        invoke(
            &self.scratch,
            "OpenBoard owner CLI",
            Command::new(checks_script()).arg("board-admin").args(args),
        )
    }

    pub(super) fn stop(&mut self) -> Result<()> {
        self.process.stop()
    }

    pub(super) fn pid(&self) -> u32 {
        self.process.pid()
    }

    pub(super) fn restart(&mut self) -> Result<()> {
        let old = self.pid();
        self.stop()?;
        self.process = start_process(fixture_root(&self.scratch)?, port(BOARD_PORT)?)?;
        log(format!(
            "OPENBOARD_RESTART old_pid={old} new_pid={} (same data directory)",
            self.pid()
        ))
    }

    pub(super) fn worker_token(&self) -> Result<String> {
        worker_token(&self.root, &self.scratch)
    }

    pub(super) fn scoped_worker(&self, issue: &str) -> Result<Observer> {
        Observer::new(
            port(BOARD_PORT)?,
            &self.worker_token()?,
            task_id(&self.scratch, issue)?,
        )
    }

    pub(super) fn enqueue(&self, issue: &str) -> Result<()> {
        let batch = self.scratch.join("queue-batch.json");
        fs::write(
            &batch,
            json!([{"key": "fixture", "text": issue}]).to_string(),
        )?;
        let batch = batch
            .to_str()
            .ok_or_else(|| io::Error::other("invalid scratch path"))?;
        let body: Value = serde_json::from_str(&self.admin(&[
            "tasks",
            "create",
            CHANNEL,
            "--file",
            batch,
            "--idempotency-key",
            issue,
            "--json",
        ])?)?;
        let task = text(&body["tasks"][0], "id")?;
        path_id(&task)?;
        fs::write(link_path(&self.scratch, issue)?, &task)?;
        log(format!("QUEUE_LINK issue={issue} task={task}"))
    }

    pub(super) fn contend(&self, issue: &str) -> Result<Observer> {
        let port = port(BOARD_PORT)?;
        let scratch = self.scratch.join("contenders").join(path_id(issue)?);
        fs::create_dir_all(&scratch)?;
        let token = self.provision(&scratch, "stage0-contender")?;
        let observer = Observer::new(port, &token, task_id(&self.scratch, issue)?)?;
        let response = observer.claim(30)?;
        let code = response.body["error"]["code"].as_str().unwrap_or("none");
        log(format!(
            "QUEUE_CONTENDER task={} HTTP {} code={code}",
            observer.task, response.status
        ))?;
        check(
            response.status == 409 && code == "task_claimed",
            "the second Board worker was not refused a held claim",
        )?;
        Ok(observer)
    }

    pub(super) fn task(&self, issue: &str) -> Result<Value> {
        let task = task_id(&self.scratch, issue)?;
        let body: Value = serde_json::from_str(&self.admin(&["read", &task, "--json"])?)?;
        check(body["message"]["id"] == task, "wrong OpenBoard task")?;
        Ok(body["message"]["task"].clone())
    }
}

fn worker_home(root: &Path, scratch: &Path) -> Result<PathBuf> {
    let relative = scratch
        .strip_prefix(root.join("work"))
        .map_err(io::Error::other)?;
    Ok(root.join(AUTH_DIR).join(relative).join("worker-home"))
}

fn worker_token(root: &Path, scratch: &Path) -> Result<String> {
    read_token(&worker_home(root, scratch)?.join(TOKEN_FILE))
}

pub(super) fn read_token(path: &Path) -> Result<String> {
    let body: Value = serde_json::from_slice(&fs::read(path)?)?;
    let token = text(&body, "token")?;
    check(!token.is_empty(), "no OpenBoard worker token")?;
    Ok(token)
}

fn link_path(scratch: &Path, issue: &str) -> Result<PathBuf> {
    Ok(scratch.join(format!("queue-task-{}", path_id(issue)?)))
}

pub(super) fn task_id(scratch: &Path, issue: &str) -> Result<String> {
    let task = fs::read_to_string(link_path(scratch, issue)?)?;
    path_id(&task)?;
    Ok(task)
}

fn fixture_root(scratch: &Path) -> Result<&Path> {
    scratch
        .ancestors()
        .nth(2)
        .ok_or_else(|| io::Error::other("invalid scratch path"))
}

pub(super) fn run(scratch: &Path, issue: &str, mode: AgentMode, config: &str) -> Result<()> {
    let task = task_id(scratch, issue)?;
    let root = fixture_root(scratch)?;
    let node = env_path(NODE_HOME)?.join("node");
    let out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(scratch.join(WORKER_LOG))?;
    let token = worker_token(root, scratch)?;
    let fingerprint = format!("{}:{:x}", token.len(), token_hash(token.as_bytes()));
    let mut command = Command::new(node);
    command
        .env_clear()
        .current_dir(scratch)
        .env("HOME", scratch)
        .env("TMPDIR", root.join("tmp"))
        .env(TOKEN, token)
        .env(TOKEN_CHECK, fingerprint)
        .env(URL, board_url()?)
        .env(PROFILE, WORKER)
        .env("DO_NOT_TRACK", "1")
        .env("NO_UPDATE_NOTIFIER", "1")
        .args([
            vb(root).as_os_str(),
            "tasks".as_ref(),
            "run".as_ref(),
            task.as_ref(),
            "--lease".as_ref(),
            LEASE.as_ref(),
            "--".as_ref(),
        ])
        // vb passes its environment to the command. The worker token is for the queue CLI only.
        .args(["/usr/bin/env", "-u", TOKEN, "-u", URL, "-u", PROFILE])
        .arg(env::current_exe()?)
        .arg(BOARD_ACTION)
        .arg(mode.label())
        .arg(scratch)
        .arg(config)
        .stdout(out.try_clone()?)
        .stderr(out);
    for name in [
        adapter_env::API_KEY,
        adapter_env::API_URL,
        adapter_env::RUN_ID,
        adapter_env::AGENT_ID,
        API_PORT_ENV,
        LOG_ENV,
    ] {
        command.env(
            name,
            env::var_os(name).ok_or_else(|| io::Error::other(format!("missing {name}")))?,
        );
    }
    check(
        command.status()?.success(),
        "vb tasks run failed; see board-worker.log",
    )
}

fn token_hash(bytes: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}

pub(super) fn check_payload_env() -> Result<()> {
    let value = env::var(TOKEN_CHECK).map_err(io::Error::other)?;
    let (width, hash) = value
        .split_once(':')
        .ok_or_else(|| io::Error::other("invalid Board token fingerprint"))?;
    let width: usize = width.parse().map_err(io::Error::other)?;
    check(width > 0, "empty Board token fingerprint")?;
    let hash = u64::from_str_radix(hash, 16).map_err(io::Error::other)?;
    let contains_token = |value: &std::ffi::OsStr| {
        value
            .as_encoded_bytes()
            .windows(width)
            .any(|part| token_hash(part) == hash)
    };
    check(
        env::var_os(TOKEN).is_none()
            && env::vars_os()
                .all(|(name, value)| !contains_token(&name) && !contains_token(&value))
            && env::args_os().all(|arg| !contains_token(&arg)),
        "Board worker token found in payload argv or environment",
    )
}

pub(super) fn checked_out_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("board-checked-out-{run}"))
}

pub(super) const HOLD_SECS: u64 = 20;

pub(super) fn hold_expired_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("hold-expired-{run}"))
}

pub(super) fn finish_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("finish-{run}"))
}

pub(super) fn held_claim(fixture: &Fixture, queue: &Queue, active: &RunFile) -> Result<()> {
    let issue = &active.issue_id;
    let task = task_id(&fixture.scratch, issue)?;
    let held = queue.task(issue)?;
    let actor = text(&held["claim"], "actor")?;
    check(
        held["state"] == "claimed" && held["epoch"] == 1 && actor.ends_with("+stage0-worker"),
        "vb did not hold the first scoped claim",
    )?;
    let starts = fixture.starts(&active.run_id)?;
    check(
        starts == 1,
        "expected one command start from the held Board claim",
    )?;
    log(format!(
        "QUEUE_CLAIM issue={issue} run={} task={task} claim_epoch=1 actor={actor} command_starts={starts}",
        active.run_id
    ))
}

pub(super) fn candidate(fixture: &Fixture) -> Result<()> {
    let queue = fixture
        .queue
        .as_ref()
        .ok_or_else(|| io::Error::other("candidate requires STAGE0_BOARD=1"))?;
    let agent = fixture.agent("candidate", AgentMode::HeldExit0, 45, "")?;
    let issue = fixture.issue(&agent, "candidate")?;
    let active = fixture.active(&issue)?;
    held_claim(fixture, queue, &active)?;
    fs::File::create(finish_path(&fixture.scratch, &active.run_id))?;
    wait(20, "vb to settle the claim", || {
        Ok((queue.task(&issue)?["state"] == "completed").then_some(()))
    })?;
    check(
        fixture.starts(&active.run_id)? == 1,
        "Board command started more than once",
    )
}
