mod transcript;
mod worker;

use crate::{
    Result, WORK_DIR, api_url, append_log, check, checks_script, env_path,
    fixture::{Fixture, Process, verify_listeners},
    log, out_log, text, wait,
};
use paperclip_flow::{
    paperclip::{Client, Response, path_id},
    runfile::RunFile,
};
use serde_json::{Value, json};
use std::{
    cell::{Ref, RefCell},
    fmt, fs, io,
    net::TcpStream,
    path::{Path, PathBuf},
    process::Command,
    time::Duration,
};
use transcript::invoke;
pub(super) use transcript::{CLI_LOG, TRANSCRIPT_ROOT, transcript_path, transcript_root};
pub(super) use worker::{
    AUTH_ROOT, BOARD_ACTION, TOKEN_FILE, WORKER_LOG, auth_root, check_payload_env,
    checked_out_path, finish_path, hold_expired_path, owner_probe_path, probe_payload_access,
    read_token, run,
};
use worker::{worker_home, worker_token};

pub(super) const NODE_HOME: &str = "STAGE0_NODE_HOME";
pub(super) const BOARD_PORT: &str = "STAGE0_SPARE_PORT";
pub(super) const FIXTURE_URL: &str = "STAGE0_BOARD_URL";
pub(super) const FIXTURE_ROOT: &str = "STAGE0_BOARD_ROOT";
const OPENBOARD_VERSION: &str = "STAGE0_OPENBOARD_VERSION";
const VB_VERSION: &str = "STAGE0_VB_VERSION";
pub(super) const WORKER: &str = "stage0-worker";
pub(super) const SERVER_LOG: &str = "board-server";
const CHANNEL: &str = "dev";
pub(super) const LEASE_SECS: u64 = 30;
pub(super) const HOLD_SECS: u64 = 20;
pub(super) const READY_STATE: &str = "ready";
pub(super) const FAILED_STATE: &str = "failed";
pub(super) const CLAIMED_STATE: &str = "claimed";

pub(super) fn claim_ended(state: &str) -> bool {
    matches!(state, READY_STATE | FAILED_STATE)
}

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
    api_path: String,
}

impl Observer {
    fn new(port: u16, token: &str, task: String) -> Result<Self> {
        let (origin, api_path) = board_endpoint(port)?;
        Ok(Self {
            client: Client::new(&origin, Some(token), None)?,
            task,
            api_path,
        })
    }

    pub(super) fn claim(&self, lease: u64) -> Result<Response> {
        self.client.request(
            "POST",
            &format!("{}/tasks/{}/claim", self.api_path, self.task),
            Some(&json!({"lease": lease})),
            &[],
        )
    }

    pub(super) fn task(&self) -> Result<Value> {
        let response = self.client.request(
            "GET",
            &format!("{}/messages/{}", self.api_path, self.task),
            None,
            &[],
        )?;
        let status = response.status;
        let body = response
            .require_success()
            .map_err(|_| io::Error::other(format!("OpenBoard task read returned HTTP {status}")))?;
        task_of(&body, &self.task)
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

pub(super) fn board_url() -> Result<String> {
    crate::setting(FIXTURE_URL)
}

fn board_endpoint(port: u16) -> Result<(String, String)> {
    let origin = api_url(port);
    let url = board_url()?;
    let path = url
        .strip_prefix(&origin)
        .ok_or_else(|| io::Error::other("OpenBoard URL does not match the scratch listener"))?;
    Ok((origin, path.to_owned()))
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

        let ob_version: String = crate::setting(OPENBOARD_VERSION)?;
        let vb_version: String = crate::setting(VB_VERSION)?;
        let ob = queue.admin(&["--version"])?;
        check(
            ob.trim() == format!("ob {ob_version}"),
            "unexpected OpenBoard version",
        )?;

        let version = invoke(
            root,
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
        let secret_arg = path_str(&secret)?;
        let name = scratch
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::other("invalid scratch name"))?;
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
            &self.root,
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
        let connection_secret = connection_secret?;
        let connection_secret = connection_secret.trim();
        check(
            !connection_secret.is_empty(),
            "empty Board connection secret",
        )?;
        self.connection_secrets
            .borrow_mut()
            .push(connection_secret.to_owned());
        removed?;
        read_token(&home.join(TOKEN_FILE))
    }

    pub(super) fn connection_secrets(&self) -> Ref<'_, Vec<String>> {
        self.connection_secrets.borrow()
    }

    fn admin(&self, args: &[&str]) -> Result<String> {
        invoke(
            &self.root,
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
            401 | 403 => Err(io::Error::other(format!(
                "OpenBoard rejected the contender's access (HTTP {status}, {code})"
            ))),
            _ => {
                let unexpected = format!(
                    "OpenBoard contender claim returned HTTP {status}, {code}; expected 409 task_claimed"
                );
                if response.require_success().is_ok() {
                    return Err(io::Error::other(format!(
                        "OpenBoard granted a second claim on a held task (HTTP {status})"
                    )));
                }
                Err(io::Error::other(unexpected))
            }
        }
    }

    pub(super) fn task(&self, issue: &str) -> Result<Value> {
        let task = task_id(&self.scratch, issue)?;
        let body: Value = serde_json::from_str(&self.admin(&["read", &task, "--json"])?)?;
        task_of(&body, &task)
    }
}

fn link_path(scratch: &Path, issue: &str) -> Result<PathBuf> {
    Ok(scratch.join(format!("queue-task-{}", path_id(issue)?)))
}

pub(super) fn task_id(scratch: &Path, issue: &str) -> Result<String> {
    fs::read_to_string(link_path(scratch, issue)?)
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
            .is_some_and(|state| claim_ended(&state.0))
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
    if state != CLAIMED_STATE {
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

#[cfg(test)]
mod tests {
    use super::claim_ended;

    #[test]
    fn a_board_claim_ends_in_ready_or_failed() {
        assert!(claim_ended("ready"));
        assert!(claim_ended("failed"));
        assert!(!claim_ended("claimed"));
    }
}
