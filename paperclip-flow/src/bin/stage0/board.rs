use crate::{
    API_PORT_ENV, LOG_ENV, Result, WORK_DIR, api_url, append_log, check, checks_script, env_path,
    fixture::{Fixture, Process, verify_listeners},
    lifecycle::AgentMode,
    log, out_log, text, wait,
};
use paperclip_flow::{
    paperclip::{Client, Response, adapter_env, path_id},
    runfile::RunFile,
};
use serde_json::{Value, json};
use std::{
    cell::{Ref, RefCell},
    env, fmt, fs,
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
pub(super) const FIXTURE_ROOT: &str = "STAGE0_BOARD_ROOT";
const BOARD_VERSIONS: &str = include_str!("../../../checks/board-versions");
pub(super) const WORKER: &str = "stage0-worker";
const TOKEN: &str = "BOARD_TOKEN";
const TOKEN_CHECK: &str = "STAGE0_BOARD_TOKEN_CHECK";
pub(super) const AUTH_ROOT: &str = "STAGE0_BOARD_AUTH_ROOT";
pub(super) const TRANSCRIPT_ROOT: &str = "STAGE0_BOARD_TRANSCRIPT_ROOT";
pub(super) const CLI_LOG: &str = "queue-cli.out";
pub(super) const WORKER_LOG: &str = "board-worker.log";
pub(super) const SERVER_LOG: &str = "board-server";
pub(super) const TOKEN_FILE: &str = ".config/openboard/agent.json";
const URL: &str = "BOARD_URL";
const PROFILE: &str = "BOARD_PROFILE";
const BIN: &str = "board-bin";
const CHANNEL: &str = "dev";
pub(super) const LEASE_SECS: u64 = 30;
const CLI_WAIT: u64 = 10;

pub(super) struct Queue {
    process: Process,
    root: PathBuf,
    scratch: PathBuf,
    port: u16,
    connection_secrets: RefCell<Vec<String>>,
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
        let response = self.client.request(
            "GET",
            &format!("{}/messages/{}", self.path, self.task),
            None,
            &[],
        )?;
        check(
            (200..300).contains(&response.status),
            &format!("OpenBoard task read returned HTTP {}", response.status),
        )?;
        task_of(&response.body, &self.task)
    }
}

fn task_of(body: &Value, id: &str) -> Result<Value> {
    check(body["message"]["id"] == id, "wrong OpenBoard task")?;
    Ok(body["message"]["task"].clone())
}

fn path_str(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| io::Error::other("invalid scratch path"))
}

fn board_url() -> Result<String> {
    crate::setting(FIXTURE_URL)
}

fn vb(root: &Path) -> PathBuf {
    root.join(BIN).join("node_modules/.bin/vb")
}

fn invoke(home: &Path, label: &str, command: &mut Command) -> Result<String> {
    fs::create_dir_all(home)?;
    let path = home.join(CLI_LOG);
    let stdout = home.join("last-cli-stdout");
    let mut log = append_log(&path)?;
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
    let out = append_log(out_log(root, SERVER_LOG))?;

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
            &format!(
                "OpenBoard exited; see {SERVER_LOG}.{}",
                crate::LOG_EXTENSION
            ),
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
            port,
            connection_secrets: RefCell::default(),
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
            &transcript_dir(root, scratch)?,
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
        let secret_arg = path_str(&secret)?;
        let name = scratch
            .file_name()
            .ok_or_else(|| io::Error::other("invalid scratch name"))?;
        let name = path_str(Path::new(name))?;
        let connection_name = format!("{name}-{profile}");
        self.admin(&[
            "connections",
            "create",
            &connection_name,
            "--can",
            &format!("{CHANNEL}=read,post,label"),
            "--profiles",
            profile,
            "--secret-file",
            secret_arg,
        ])?;

        let connection_secret = fs::read_to_string(&secret);
        let connected = invoke(
            &transcript_dir(&self.root, scratch)?,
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
        let connection_secret = connection_secret?;
        let connection_secret = connection_secret.trim();
        check(
            !connection_secret.is_empty(),
            "empty Board connection secret",
        )?;
        self.connection_secrets
            .borrow_mut()
            .push(connection_secret.to_owned());
        connected?;
        removed?;
        read_token(&home.join(TOKEN_FILE))
    }

    pub(super) fn connection_secrets(&self) -> Ref<'_, Vec<String>> {
        self.connection_secrets.borrow()
    }

    fn admin(&self, args: &[&str]) -> Result<String> {
        invoke(
            &transcript_dir(&self.root, &self.scratch)?,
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
        self.process = start_process(&self.root, self.port)?;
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
            self.port,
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

        let batch = path_str(&batch)?;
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
        let scratch = self.scratch.join("contenders").join(path_id(issue)?);
        fs::create_dir_all(&scratch)?;
        let token = self.provision(&scratch, "stage0-contender")?;
        let observer = Observer::new(self.port, &token, task_id(&self.scratch, issue)?)?;

        let response = observer.claim(LEASE_SECS)?;
        let code = response.body["error"]["code"].as_str().unwrap_or("none");
        log(format!(
            "QUEUE_CONTENDER task={} HTTP {} code={code}",
            observer.task, response.status
        ))?;
        let status = response.status;
        match status {
            409 if code == "task_claimed" => Ok(observer),
            200..=299 => Err(io::Error::other(format!(
                "OpenBoard granted a second claim on a held task (HTTP {status})"
            ))),
            401 | 403 => Err(io::Error::other(format!(
                "OpenBoard rejected the contender's access (HTTP {status}, {code})"
            ))),
            _ => Err(io::Error::other(format!(
                "OpenBoard contender claim returned HTTP {status}, {code}; expected 409 task_claimed"
            ))),
        }
    }

    pub(super) fn task(&self, issue: &str) -> Result<Value> {
        let task = task_id(&self.scratch, issue)?;
        let body: Value = serde_json::from_str(&self.admin(&["read", &task, "--json"])?)?;
        task_of(&body, &task)
    }
}

pub(super) fn auth_root(root: &Path) -> Result<PathBuf> {
    fixture_path(root, AUTH_ROOT)
}

pub(super) fn transcript_root(root: &Path) -> Result<PathBuf> {
    fixture_path(root, TRANSCRIPT_ROOT)
}

fn fixture_path(root: &Path, name: &str) -> Result<PathBuf> {
    let path = env_path(name)?;
    check(
        path.starts_with(root),
        &format!("{name} is outside the scratch root"),
    )?;
    Ok(path)
}

fn relative_work<'a>(root: &Path, scratch: &'a Path) -> Result<&'a Path> {
    scratch.strip_prefix(root.join(WORK_DIR)).map_err(|_| {
        io::Error::other(format!(
            "scratch folder {} is outside the fixture work directory",
            scratch.display()
        ))
    })
}

fn worker_home(root: &Path, scratch: &Path) -> Result<PathBuf> {
    Ok(auth_root(root)?
        .join(relative_work(root, scratch)?)
        .join("worker-home"))
}

pub(super) fn transcript_dir(root: &Path, scratch: &Path) -> Result<PathBuf> {
    Ok(transcript_root(root)?.join(relative_work(root, scratch)?))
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
    fs::read_to_string(link_path(scratch, issue)?)
}

pub(super) fn run(
    scratch: &Path,
    issue: &str,
    mode: AgentMode,
    config: &str,
    client: &Client,
    run: &str,
) -> Result<()> {
    let task = task_id(scratch, issue)?;
    let root = env_path(FIXTURE_ROOT)?;
    let node = env_path(NODE_HOME)?.join("node");
    let out = append_log(scratch.join(WORKER_LOG))?;

    let token = worker_token(&root, scratch)?;
    if matches!(mode, AgentMode::Gateway) {
        crate::gateway::check_board_session(client, run, config, &token)?;
    }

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
            vb(&root).as_os_str(),
            "tasks".as_ref(),
            "run".as_ref(),
            task.as_ref(),
            "--lease".as_ref(),
            format!("{LEASE_SECS}s").as_ref(),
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
        FIXTURE_ROOT,
        FIXTURE_URL,
        BOARD_PORT,
        TRANSCRIPT_ROOT,
        LOG_ENV,
    ] {
        command.env(
            name,
            env::var_os(name).ok_or_else(|| io::Error::other(format!("missing {name}")))?,
        );
    }

    check(
        command.status()?.success(),
        &format!("vb tasks run failed; see {WORKER_LOG}"),
    )
}

pub(super) fn owner_probe_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("board-owner-probe-{run}"))
}

pub(super) fn probe_payload_access(scratch: &Path, issue: &str, run: &str) -> Result<()> {
    let transcript = transcript_dir(&env_path(FIXTURE_ROOT)?, scratch)?.join(CLI_LOG);
    match fs::File::open(transcript) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            log("Board CLI transcript read denied to payload")?;
        }
        _ => {
            return Err(io::Error::other(
                "Board CLI transcript isolation not proved",
            ));
        }
    }

    let origin = api_url(crate::port(BOARD_PORT)?);
    let url = board_url()?;
    let api = url
        .strip_prefix(&origin)
        .ok_or_else(|| io::Error::other("OpenBoard URL does not match the scratch listener"))?;
    let task = task_id(scratch, issue)?;
    let path = format!("{api}/messages/{}", path_id(&task)?);
    let response = Client::new(&origin, None, None)?.request("GET", &path, None, &[])?;
    log(format!(
        "Payload without Board credentials: owner task read HTTP {}",
        response.status
    ))?;
    fs::write(owner_probe_path(scratch, run), response.status.to_string())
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

#[derive(Debug)]
pub(super) struct ClaimNotHeld(String);

impl fmt::Display for ClaimNotHeld {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "expected a held OpenBoard claim, found state {}", self.0)
    }
}

impl std::error::Error for ClaimNotHeld {}

impl ClaimNotHeld {
    pub(super) fn after_release(error: &io::Error) -> bool {
        error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<Self>())
            .is_some_and(|state| matches!(state.0.as_str(), "ready" | "failed"))
    }
}

pub(super) fn held_claim(fixture: &Fixture, queue: &Queue, active: &RunFile) -> Result<()> {
    let issue = &active.issue_id;
    let task = task_id(&fixture.scratch, issue)?;
    let held = queue.task(issue)?;
    check(
        held["epoch"] == 1,
        &format!("expected OpenBoard claim epoch 1, found {}", held["epoch"]),
    )?;
    let state = text(&held, "state")?;
    if state != "claimed" {
        return Err(io::Error::other(ClaimNotHeld(state)));
    }
    let actor = text(&held["claim"], "actor")?;
    check(
        is_worker(&actor),
        "OpenBoard claim was held by another worker",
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

pub(super) fn is_worker(actor: &str) -> bool {
    actor
        .rsplit_once('+')
        .is_some_and(|(_, profile)| profile == WORKER)
}
