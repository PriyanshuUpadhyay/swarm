use common::{Running, TempDir};
use paperclip_flow::{
    cli, group, needs,
    paperclip::{BOARD_KEY_ENV, adapter_env, issue},
    runfile,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

mod common;

#[path = "flow/admission.rs"]
mod admission;
#[path = "flow/kill_switch.rs"]
mod kill_switch;
#[path = "flow/resolve.rs"]
mod resolve;
#[path = "flow/watchdog_identity.rs"]
mod watchdog_identity;
#[path = "flow/wrapper.rs"]
mod wrapper;

const WRAP: &str = env!("CARGO_BIN_EXE_flow-wrap");
const WATCHDOG: &str = env!("CARGO_BIN_EXE_flow-watchdog");
const AGENT: &str = "agent-A";
const ISSUE: &str = "issue-A";
const PROJECT: &str = "project-A";
const TREE_LIMIT: usize = 2;
const WRAPPER_GONE: &str = "wrapper process is gone";
const STARTED: &str = "started";
const PIDS_FILE: &str = "pids";
const STARTS_FILE: &str = "starts";
const ORDER_FILE: &str = "order";
const RUN_READ_FAILS: &str = "run-read-fails";
const ISSUE_READ_FAILS: &str = "issue-read-fails";
const UNREADABLE_ISSUE: &str = "unreadable-issue";

struct State(TempDir);

impl State {
    fn new() -> Self {
        Self(TempDir::new())
    }

    fn set_config(&self, set: impl FnOnce(&mut Value)) {
        let path = self.path().join("config.json");
        let mut config = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        set(&mut config);
        fs::write(path, config.to_string()).unwrap();
    }

    fn configured() -> Self {
        let state = Self::new();
        state.write_config(PROJECT);
        state
    }

    fn write_config(&self, project: &str) {
        let config = json!({
            "project_id": project,
            "repo": "example-org/example-repo",
            "base_branch": "main",
            "paperclip_web_url": "http://127.0.0.1:1",
            "tree_task_limit": TREE_LIMIT,
        });
        fs::write(self.path().join("config.json"), config.to_string()).unwrap();
    }

    fn path(&self) -> &Path {
        self.0.path()
    }
}

#[derive(Debug, PartialEq)]
struct Request {
    line: String,
    body: Value,
}

struct Api {
    listener: TcpListener,
    url: String,
}

impl Api {
    fn new() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        Self { listener, url }
    }

    fn serve(&self, count: usize) -> thread::JoinHandle<Vec<Request>> {
        self.serve_with_patch_rejected(count, false)
    }

    fn serve_with_patch_rejected(
        &self,
        count: usize,
        reject: bool,
    ) -> thread::JoinHandle<Vec<Request>> {
        self.serve_with(count, reject, |_, _| {})
    }

    fn serve_with(
        &self,
        count: usize,
        reject: bool,
        before_response: impl Fn(&str, &mut Value) + Send + 'static,
    ) -> thread::JoinHandle<Vec<Request>> {
        let listener = self.listener.try_clone().unwrap();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            (0..count)
                .map(|_| {
                    let (mut stream, request) = accept_request(&listener, deadline);
                    serve_request(&mut stream, request, reject, &before_response)
                })
                .collect()
        })
    }
}

fn accept_request(listener: &TcpListener, deadline: Instant) -> (TcpStream, Request) {
    let (mut stream, _) = until(deadline, || listener.accept().ok());
    stream.set_nonblocking(false).unwrap();
    let request = read_request(&mut stream);
    (stream, request)
}

fn read_request(stream: &mut TcpStream) -> Request {
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut size = 0;
    loop {
        let mut header = String::new();
        assert_ne!(reader.read_line(&mut header).unwrap(), 0);
        if header == "\r\n" {
            break;
        }
        if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
            size = value.trim().parse().unwrap();
        }
    }

    let mut body = vec![0; size];
    reader.read_exact(&mut body).unwrap();
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };

    Request {
        line: line.trim_end().into(),
        body,
    }
}

const PARENT_RUN: &str = "parent-record";
const RETRY_FIRST_RUN: &str = "retry-first-run";
const PAST_LIMIT_RUN: &str = "past-tree-limit";
const SECOND_RUN: &str = "second-run";
const SECOND: &str = "second-child";
const TOO_DEEP_RUN: &str = "child-of-child";
const FAILED_TREE_READ_RUN: &str = "unreadable-tree-parent";
const READ_FAILED_CHILD: &str = "child-of-unreadable-parent";
const CHILD: &str = "tree-child";
const THIRD: &str = "third-child";
const GRANDCHILD: &str = "grandchild";
const LEAD: &str = "tree-lead";
const COMPANY: &str = "tree-company";

fn children_path() -> String {
    format!(
        "/api/companies/{COMPANY}/issues?parentId={LEAD}&sortField=created&sortDir=asc&limit={TREE_LIMIT}"
    )
}

fn paperclip_response(path: &str) -> Option<Value> {
    if let Some(run) = path.strip_prefix("/api/heartbeat-runs/") {
        let issue = match run {
            PARENT_RUN | RETRY_FIRST_RUN => CHILD,
            PAST_LIMIT_RUN => THIRD,
            SECOND_RUN => SECOND,
            TOO_DEEP_RUN => GRANDCHILD,
            FAILED_TREE_READ_RUN => READ_FAILED_CHILD,
            _ => return None,
        };
        return Some(json!({"issueId": issue}));
    }

    if let Some(issue_id) = path.strip_prefix("/api/issues/") {
        let parent = match issue_id {
            LEAD => None,
            CHILD | SECOND | THIRD => Some(LEAD),
            GRANDCHILD => Some(CHILD),
            READ_FAILED_CHILD => Some(UNREADABLE_ISSUE),
            _ => return None,
        };
        return Some(json!({
            "id": issue_id, "companyId": COMPANY, "projectId": PROJECT, "parentId": parent
        }));
    }

    if path == children_path() {
        let children = [CHILD, SECOND, THIRD];
        return Some(
            children
                .into_iter()
                .take(TREE_LIMIT)
                .map(|id| json!({"id": id, "parentId": LEAD}))
                .collect(),
        );
    }

    None
}

fn serve_request(
    stream: &mut TcpStream,
    request: Request,
    reject_patch: bool,
    before_response: impl FnOnce(&str, &mut Value),
) -> Request {
    let Request { line, body } = &request;
    let descriptor = &body[issue::UNBLOCK_DESCRIPTOR];

    let status = if (reject_patch && line.starts_with("PATCH "))
        || line.contains(&format!("/{RUN_READ_FAILS} "))
        || line.contains(&format!("/{UNREADABLE_ISSUE} "))
    {
        "403 Forbidden"
    } else if line.starts_with("PATCH ")
        && body[issue::STATUS] == issue::BLOCKED
        && (descriptor[issue::OWNER] != unblock_owner()
            || descriptor[issue::ACTION].as_str().is_none_or(str::is_empty))
    {
        "422 Unprocessable Content"
    } else {
        "200 OK"
    };

    let mut response = if line.contains(&format!("/{ISSUE_READ_FAILS} ")) {
        json!({"issueId": UNREADABLE_ISSUE})
    } else if let Some(response) = line
        .strip_prefix("GET ")
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(paperclip_response)
    {
        response
    } else if line.starts_with("GET /api/heartbeat-runs/") {
        json!({"issueId": ISSUE})
    } else if line.starts_with("GET /api/issues/") {
        json!({"id": ISSUE, "projectId": PROJECT, "identifier": "PC-1", "title": "Run task", "parentId": null})
    } else {
        json!({})
    };

    before_response(line, &mut response);
    let response = response.to_string();

    send_response(stream, status, &response);
    request
}

fn send_response(stream: &mut TcpStream, status: &str, response: &str) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len()
    )
    .unwrap();
}

fn until<T>(deadline: Instant, mut check: impl FnMut() -> Option<T>) -> T {
    loop {
        if let Some(result) = check() {
            return result;
        }
        assert!(
            Instant::now() < deadline,
            "operation did not finish before its test deadline"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

impl Running {
    fn wait(&mut self) -> ExitStatus {
        until(Instant::now() + Duration::from_secs(8), || {
            self.0.try_wait().unwrap()
        })
    }
}

fn wrap(state: &State, api: &Api, run: &str, limit: &str) -> Command {
    let mut command = Command::new(WRAP);
    command
        .current_dir(state.path())
        .args([cli::STATE_DIR, ".", cli::TIME_LIMIT_SECS, limit])
        .env_clear()
        .env(adapter_env::API_URL, &api.url)
        .env(
            adapter_env::API_KEY,
            format!("test-{}-{run}", std::process::id()),
        )
        .env(adapter_env::RUN_ID, run)
        .env(adapter_env::AGENT_ID, AGENT)
        .stdout(Stdio::null());

    command
}

fn shell(script: &str) -> [&str; 4] {
    [cli::COMMAND_START, "/bin/sh", "-c", script]
}

fn mark_started() -> String {
    format!("touch {STARTED}")
}

fn watchdog(state: &State) -> Command {
    let mut command = Command::new(WATCHDOG);
    command
        .current_dir(state.path())
        .env_clear()
        .args([cli::STATE_DIR, "."]);
    command
}

fn assert_settlement(requests: Vec<Request>, status: &str) {
    assert_eq!(requests.len(), 4);
    assert!(requests[0].line.starts_with("GET /api/heartbeat-runs/"));
    assert_eq!(
        requests[1].line,
        format!("GET /api/issues/{ISSUE} HTTP/1.1")
    );
    let requests = &requests[2..];
    assert_issue_patch(&requests[0]);
    assert_eq!(requests[0].body[issue::STATUS], status);
    assert_eq!(
        requests[1].line,
        format!("POST /api/issues/{ISSUE}/comments HTTP/1.1")
    );

    let comment = requests[1].body[issue::COMMENT_BODY].as_str().unwrap();
    assert!(!comment.is_empty());
    if status == issue::BLOCKED {
        let descriptor = &requests[0].body[issue::UNBLOCK_DESCRIPTOR];
        assert_eq!(descriptor[issue::OWNER], unblock_owner());
        assert!(
            descriptor[issue::ACTION]
                .as_str()
                .is_some_and(|action| action.contains(comment))
        );
    }
}

fn unblock_owner() -> Value {
    json!({ (issue::AGENT_ID): AGENT })
}

fn assert_issue_patch(request: &Request) {
    assert_eq!(request.line, format!("PATCH /api/issues/{ISSUE} HTTP/1.1"));
}

fn write_stop_claim(state: &State, run_id: &str, body: &str) {
    let claims = state.path().join(runfile::STOP_CLAIMS_DIR);
    fs::create_dir(&claims).unwrap();
    fs::write(claims.join(format!("{run_id}.json")), body).unwrap();
}

fn watchdog_once(state: &State) {
    let mut watchdog = Running(watchdog(state).arg(cli::ONCE).spawn().unwrap());
    assert!(watchdog.wait().success());
}

#[test]
fn watchdog_once_records_completed_empty_scan() {
    let state = State::new();
    let before = runfile::unix_secs();
    watchdog_once(&state);

    let path = state.path().join("watchdog.json");
    let heartbeat: Value = serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
    let checked = heartbeat["last_check_unix_secs"].as_u64().unwrap();
    assert!((before..=runfile::unix_secs()).contains(&checked));
    assert_eq!(heartbeat["tick_secs"], 15);

    let earlier = json!({"last_check_unix_secs": 1, "tick_secs": 15});
    fs::write(&path, earlier.to_string()).unwrap();
    fs::write(runfile::dir(state.path()), "not a directory").unwrap();
    let mut tick = Running(watchdog(&state).arg(cli::ONCE).spawn().unwrap());
    assert!(!tick.wait().success());
    assert_eq!(
        serde_json::from_reader::<_, Value>(fs::File::open(&path).unwrap()).unwrap(),
        earlier
    );
}

fn assert_watchdog_settled(state: &State, path: &Path, run_id: &str, kind: &str, cause: &str) {
    assert!(!path.exists());
    assert!(runfile::settled(path).is_file());

    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0][needs::RUN_ID], run_id);
    assert_eq!(entries[0]["kind"], kind);
    assert_eq!(entries[0]["cause"], cause);
}

#[test]
fn mark_needs_handled_then_undo() {
    let state = State::new();
    let state = state.path();
    fs::write(
        state.join("needs-you.json"),
        r#"[{"id":"old:failed","kind":"failed","issue_id":"issue","run_id":"old","issue_key":null,"cause":"command failed","command_result":null,"exit_code":null,"at_unix_secs":1,"handled_unix_secs":null,"newer_run_id":null,"future":{"detail":"keep"}}]"#,
    )
    .unwrap();

    needs::set_handled(state, "old:failed", true, 2).unwrap();
    needs::set_handled(state, "old:failed", true, 3).unwrap();
    let entries = needs::list(state).unwrap();
    assert_eq!(entries[0]["handled_unix_secs"], 2);
    assert_eq!(entries[0]["future"], json!({"detail": "keep"}));

    needs::set_handled(state, "old:failed", false, 4).unwrap();
    assert_eq!(
        needs::list(state).unwrap()[0]["handled_unix_secs"],
        Value::Null
    );
}

#[test]
fn undo_leaves_superseded_entry_unchanged() {
    let state = State::new();
    let state = state.path();
    let mut entry = needs::Entry::new("issue", "old", "failed", "command failed", 1);
    entry.newer_run_id = Some("new".into());
    needs::upsert(state, entry).unwrap();
    let path = state.join("needs-you.json");
    let before = fs::read(&path).unwrap();
    assert!(matches!(
        needs::set_handled(state, "old:failed", false, 2),
        Err(needs::HandledError::Superseded)
    ));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn link_newer_run_to_previous_entries_on_same_issue() {
    let state = State::new();
    let state = state.path();
    for (issue, run) in [
        ("issue", "old"),
        ("issue", "new"),
        ("other", "other"),
        ("", "unknown"),
    ] {
        assert!(
            needs::upsert(
                state,
                needs::Entry::new(issue, run, "failed", "command failed", 1)
            )
            .unwrap()
        );
    }
    assert!(
        !needs::upsert(
            state,
            needs::Entry::new("issue", "old", "failed", "repeat", 2)
        )
        .unwrap()
    );
    assert_eq!(needs::link_newer(state, "issue", "new").unwrap(), 1);
    assert_eq!(needs::link_newer(state, "issue", "new").unwrap(), 0);
    let entries = needs::list(state).unwrap();
    assert_eq!(entries[0]["newer_run_id"], "new");
    assert_eq!(entries[0]["cause"], "command failed");
    assert!(
        entries[1..]
            .iter()
            .all(|entry| entry["newer_run_id"].is_null())
    );
}

// These processes exit on TERM and the shell reaps its child before exiting.
fn live_tree() -> String {
    format!("trap 'wait; exit 0' TERM; /bin/sleep 60 & echo \"$$ $!\" > {PIDS_FILE}; wait")
}

fn pids(state: &State) -> Vec<i32> {
    until(Instant::now() + Duration::from_secs(1), || {
        let data = fs::read_to_string(state.path().join(PIDS_FILE)).ok()?;
        let pids = data
            .split_whitespace()
            .map(str::parse)
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        (pids.len() == 2).then_some(pids)
    })
}

fn assert_stopped(pids: &[i32]) {
    for &pid in pids {
        until(Instant::now() + Duration::from_secs(1), || {
            // SAFETY: signal 0 only checks if this process ID exists.
            let result = unsafe { libc::kill(pid, 0) };
            (result == -1 && std::io::Error::last_os_error().raw_os_error() == Some(libc::ESRCH))
                .then_some(())
        });
    }
}

fn settled_run(state: &State, run: &str) -> Value {
    let path = runfile::path(state.path(), run).unwrap();
    assert!(!path.exists());
    serde_json::from_reader(fs::File::open(runfile::settled(&path)).unwrap()).unwrap()
}

#[test]
fn binaries_show_help_on_stdout() {
    for binary in [WRAP, WATCHDOG] {
        for option in [cli::HELP, cli::SHORT_HELP] {
            let mut help = Command::new(binary);
            help.arg(option).env_remove(BOARD_KEY_ENV);
            assert_help(&mut help);
            if binary == WRAP {
                assert_help(help.env(BOARD_KEY_ENV, "fixture-help"));
            }
        }
    }
}

fn assert_help(command: &mut Command) {
    let output = command.output().unwrap();
    assert!(output.status.success(), "status: {}", output.status);
    assert!(output.stdout.starts_with(b"usage:"));
    assert!(output.stderr.is_empty());
}

#[test]
fn watchdog_dead_wrapper() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(2);
    let run = "abandoned";
    let mut wrapper = Running(
        wrap(&state, &api, run, "15")
            .args(shell(&live_tree()))
            .spawn()
            .unwrap(),
    );

    let pids = pids(&state);
    let path = runfile::path(state.path(), run).unwrap();
    until(Instant::now() + Duration::from_secs(1), || {
        path.is_file().then_some(())
    });

    let active = fs::read(&path).unwrap();
    fs::write(state.path().join("stopped.json"), r#"{"at_unix_secs":1}"#).unwrap();
    wrapper.0.kill().unwrap();
    wrapper.wait();
    requests.join().unwrap();
    watchdog_once(&state);
    assert_stopped(&pids);
    assert_watchdog_settled(&state, &path, run, "wrapper_gone", WRAPPER_GONE);
    let outcome = settled_run(&state, run);
    assert_eq!(outcome["settled"]["outcome"], "blocked");
    assert!(outcome["settled"]["paperclip_status"].is_null());

    // A crash after writing the result and before removing the active file leaves both.
    fs::write(&path, active).unwrap();
    watchdog_once(&state);
    assert_eq!(settled_run(&state, run), outcome);
    assert_eq!(needs::list(state.path()).unwrap().len(), 1);
}

#[test]
fn watchdog_free() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(1);

    let mut watchdog = Running(
        watchdog(&state)
            .args([
                cli::FREE,
                ISSUE,
                cli::API_URL,
                &api.url,
                cli::AGENT_ID,
                AGENT,
            ])
            .spawn()
            .unwrap(),
    );

    assert!(watchdog.wait().success());
    let requests = requests.join().unwrap();
    assert_issue_patch(&requests[0]);
    assert_eq!(requests[0].body, json!({(issue::STATUS): issue::TODO}));
    assert_eq!(
        api.listener.accept().err().unwrap().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
