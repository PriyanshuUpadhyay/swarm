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
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    sync::atomic::{AtomicUsize, Ordering},
    thread,
    time::{Duration, Instant},
};

#[path = "flow/watchdog_identity.rs"]
mod watchdog_identity;

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const WRAP: &str = env!("CARGO_BIN_EXE_flow-wrap");
const WATCHDOG: &str = env!("CARGO_BIN_EXE_flow-watchdog");
const AGENT: &str = "agent-A";
const ISSUE: &str = "issue-A";
const WRAPPER_GONE: &str = "wrapper process is gone";
const STARTED: &str = "started";
const PIDS_FILE: &str = "pids";
const STARTS_FILE: &str = "starts";
const ORDER_FILE: &str = "order";

struct State(PathBuf);

impl State {
    fn new() -> Self {
        let path = std::env::temp_dir().join(format!(
            "pcflow-{}-{}",
            std::process::id(),
            COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for State {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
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
        let listener = self.listener.try_clone().unwrap();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(10);
            (0..count)
                .map(|_| {
                    let (mut stream, _) = until(deadline, || listener.accept().ok());
                    stream.set_nonblocking(false).unwrap();
                    serve_request(&mut stream)
                })
                .collect()
        })
    }
}

fn serve_request(stream: &mut TcpStream) -> Request {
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

    let descriptor = &body[issue::UNBLOCK_DESCRIPTOR];
    let status = if line.starts_with("PATCH ")
        && body[issue::STATUS] == issue::BLOCKED
        && (descriptor[issue::OWNER] != unblock_owner()
            || descriptor[issue::ACTION].as_str().is_none_or(str::is_empty))
    {
        "422 Unprocessable Content"
    } else {
        "200 OK"
    };

    write!(
        reader.get_mut(),
        "HTTP/1.1 {status}\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{{}}"
    )
    .unwrap();
    Request {
        line: line.trim_end().into(),
        body,
    }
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

struct Running(Child);

impl Running {
    fn wait(&mut self) -> ExitStatus {
        until(Instant::now() + Duration::from_secs(8), || {
            self.0.try_wait().unwrap()
        })
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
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
        .env(adapter_env::TASK_ID, ISSUE)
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
    assert_eq!(requests.len(), 2);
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

    fs::write(runfile::dir(state.path()), "not a directory").unwrap();
    let mut tick = Running(watchdog(&state).arg(cli::ONCE).spawn().unwrap());
    assert!(!tick.wait().success());
    assert_eq!(
        serde_json::from_reader::<_, Value>(fs::File::open(&path).unwrap()).unwrap(),
        heartbeat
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

#[test]
fn wrap_time_limit() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(2);
    let mut wrapper = Running(
        wrap(&state, &api, "timed", "1")
            .args(shell(&live_tree()))
            .spawn()
            .unwrap(),
    );

    let pids = pids(&state);
    assert_eq!(wrapper.wait().code(), Some(1));
    assert_stopped(&pids);
    assert_settlement(requests.join().unwrap(), issue::BLOCKED);
    assert!(needs::list(state.path()).unwrap().is_empty());
}

#[test]
fn wrap_exit_zero() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(2);

    let mut wrapper = Running(
        wrap(&state, &api, "success", "5")
            .args(shell(&format!(
                "test -n \"${}\" && echo started >> {STARTS_FILE}",
                adapter_env::API_KEY
            )))
            .spawn()
            .unwrap(),
    );

    assert!(wrapper.wait().success());
    assert_eq!(
        fs::read_to_string(state.path().join(STARTS_FILE)).unwrap(),
        "started\n"
    );
    assert_settlement(requests.join().unwrap(), issue::DONE);
}

#[test]
fn wrap_exit_zero_stops_background_member() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(2);

    let run = "background";
    let pid_file = state.path().join("background-pid");

    let mut wrapper = Running(
        wrap(&state, &api, run, "5")
            .args(shell("/bin/sleep 60 & echo $! > \"$1\"; read -r start"))
            .arg("fixture")
            .arg(&pid_file)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    // The command waits on stdin until the background process identity is recorded.
    let member = until(Instant::now() + Duration::from_secs(1), || {
        let pid = fs::read_to_string(&pid_file).ok()?.trim().parse().ok()?;
        group::identity(pid).unwrap()
    });
    wrapper
        .0
        .stdin
        .take()
        .unwrap()
        .write_all(b"start\n")
        .unwrap();
    let status = wrapper.wait();

    let leftover = group::identity(member.pid).unwrap() == Some(member);
    if leftover {
        // SAFETY: signal only the background process whose start marker we recorded.
        unsafe { libc::kill(member.pid, libc::SIGKILL) };
    }
    assert!(status.success());
    assert!(!leftover, "the background member survived settlement");
    assert_settlement(requests.join().unwrap(), issue::DONE);
    assert!(!runfile::path(state.path(), run).unwrap().exists());
}

#[test]
fn wrap_refuses_board_key() {
    let state = State::new();
    let api = Api::new();
    let key = format!("fixture-board-{}", std::process::id());
    let mut wrapper = Running(
        wrap(&state, &api, "board-key", "5")
            .env(BOARD_KEY_ENV, &key)
            .args(shell(&mark_started()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    let status = until(Instant::now() + Duration::from_secs(1), || {
        let status = wrapper.0.try_wait().unwrap();
        assert!(
            matches!(api.listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "wrapper contacted Paperclip with {BOARD_KEY_ENV} set"
        );
        status
    });
    assert_eq!(status.code(), Some(2));
    assert!(!state.path().join(STARTED).exists());

    let stdout = std::io::read_to_string(wrapper.0.stdout.take().unwrap()).unwrap();
    let stderr = std::io::read_to_string(wrapper.0.stderr.take().unwrap()).unwrap();

    assert!(stdout.is_empty());
    assert!(stderr.contains(BOARD_KEY_ENV));
    assert!(!stderr.contains(&key));
}

#[cfg(target_os = "macos")]
#[test]
fn wrap_allows_unreadable_group_member() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(2);
    let mut wrapper = Running(
        wrap(&state, &api, "setuid-member", "5")
            .args(shell("/usr/bin/top -l 2 -s 1 >/dev/null"))
            .spawn()
            .unwrap(),
    );

    assert!(wrapper.wait().success());
    assert_settlement(requests.join().unwrap(), issue::DONE);
}

#[test]
fn wrap_settles_when_run_file_cannot_be_written() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(2);
    fs::write(runfile::dir(state.path()), "not a directory").unwrap();
    let mut wrapper = Running(
        wrap(&state, &api, "no-record", "5")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );

    assert_eq!(wrapper.wait().code(), Some(1));
    assert!(!state.path().join(STARTED).exists());
    until(Instant::now() + Duration::from_secs(1), || {
        requests.is_finished().then_some(())
    });
    assert_settlement(requests.join().unwrap(), issue::BLOCKED);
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
fn publish_lock() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(4);
    let leader = format!("leader-${}", adapter_env::RUN_ID);
    let record_leader = format!("echo $$ > {leader}");
    let publish = format!(
        "test -z \"${{{run_key}+x}}${{{BOARD_KEY_ENV}+x}}\" && set -- $(ps -o pgid= -p $$) && test \"$1\" -eq \"$(cat {leader})\" && mkdir publishing && trap 'rmdir publishing' EXIT && echo start >> {ORDER_FILE} && /bin/sleep 0.1 && echo end >> {ORDER_FILE}",
        run_key = adapter_env::API_KEY,
    );

    let mut wrappers: Vec<_> = ["first", "second"]
        .into_iter()
        .map(|run| {
            Running(
                wrap(&state, &api, run, "5")
                    .args([cli::PUBLISH, &publish])
                    .args(shell(&record_leader))
                    .spawn()
                    .unwrap(),
            )
        })
        .collect();

    assert!(wrappers.iter_mut().all(|wrapper| wrapper.wait().success()));
    assert_eq!(
        fs::read_to_string(state.path().join(ORDER_FILE)).unwrap(),
        "start\nend\nstart\nend\n"
    );
    assert_eq!(
        requests
            .join()
            .unwrap()
            .iter()
            .filter(|request| request.body == json!({(issue::STATUS): issue::DONE}))
            .count(),
        2
    );
}

#[test]
fn watchdog_dead_wrapper() {
    let state = State::new();
    let api = Api::new();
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

    wrapper.0.kill().unwrap();
    wrapper.wait();
    watchdog_once(&state);
    assert_stopped(&pids);
    assert_watchdog_settled(&state, &path, run, "wrapper_gone", WRAPPER_GONE);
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
