use paperclip_flow::group;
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

static COUNTER: AtomicUsize = AtomicUsize::new(0);
const WRAP: &str = env!("CARGO_BIN_EXE_flow-wrap");
const WATCHDOG: &str = env!("CARGO_BIN_EXE_flow-watchdog");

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

    let status = if line.starts_with("PATCH ")
        && body["status"] == "blocked"
        && (body["unblockDescriptor"]["owner"] != json!({ "agentId": "agent-A" })
            || body["unblockDescriptor"]["action"]
                .as_str()
                .is_none_or(str::is_empty))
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
        .args(["--state-dir", ".", "--time-limit-secs", limit])
        .env_clear()
        .env("PAPERCLIP_API_URL", &api.url)
        .env(
            "PAPERCLIP_API_KEY",
            format!("test-{}-{run}", std::process::id()),
        )
        .env("PAPERCLIP_RUN_ID", run)
        .env("PAPERCLIP_AGENT_ID", "agent-A")
        .env("PAPERCLIP_TASK_ID", "issue-A")
        .stdout(Stdio::null());

    command
}

fn watchdog(state: &State) -> Command {
    let mut command = Command::new(WATCHDOG);
    command
        .current_dir(state.path())
        .env_clear()
        .args(["--state-dir", "."]);
    command
}

fn assert_settlement(requests: Vec<Request>, status: &str) {
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].line, "PATCH /api/issues/issue-A HTTP/1.1");
    assert_eq!(requests[0].body["status"], status);
    assert_eq!(
        requests[1].line,
        "POST /api/issues/issue-A/comments HTTP/1.1"
    );

    let comment = requests[1].body["body"].as_str().unwrap();
    assert!(!comment.is_empty());
    if status == "blocked" {
        let descriptor = &requests[0].body["unblockDescriptor"];
        assert_eq!(descriptor["owner"], json!({ "agentId": "agent-A" }));
        assert!(
            descriptor["action"]
                .as_str()
                .is_some_and(|action| action.contains(comment))
        );
    }
}

// These processes exit on TERM and the shell reaps its child before exiting.
const LIVE_TREE: &str = "trap 'wait; exit 0' TERM; /bin/sleep 60 & echo \"$$ $!\" > pids; wait";

fn pids(state: &State) -> Vec<i32> {
    until(Instant::now() + Duration::from_secs(1), || {
        let data = fs::read_to_string(state.path().join("pids")).ok()?;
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
            .args(["--", "/bin/sh", "-c", LIVE_TREE])
            .spawn()
            .unwrap(),
    );

    let pids = pids(&state);
    assert_eq!(wrapper.wait().code(), Some(1));
    assert_stopped(&pids);
    assert_settlement(requests.join().unwrap(), "blocked");
    assert!(!state.path().join("needs-you.json").exists());
}

#[test]
fn wrap_exit_zero() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(2);

    let mut wrapper = Running(
        wrap(&state, &api, "success", "5")
            .args([
                "--",
                "/bin/sh",
                "-c",
                "test -n \"$PAPERCLIP_API_KEY\" && echo started >> starts",
            ])
            .spawn()
            .unwrap(),
    );

    assert!(wrapper.wait().success());
    assert_eq!(
        fs::read_to_string(state.path().join("starts")).unwrap(),
        "started\n"
    );
    assert_settlement(requests.join().unwrap(), "done");
}

#[test]
fn wrap_exit_zero_stops_background_member() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(2);

    let mut wrapper = Running(
        wrap(&state, &api, "background", "5")
            .args([
                "--",
                "/bin/sh",
                "-c",
                "/bin/sleep 600 & echo $! > background; exit 0",
            ])
            .spawn()
            .unwrap(),
    );

    assert!(wrapper.wait().success());
    let pid = fs::read_to_string(state.path().join("background"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let leftover = group::identity(pid).unwrap().is_some();
    if leftover {
        // SAFETY: clean up the known sleep process if the wrapper left it running.
        unsafe { libc::kill(pid, libc::SIGKILL) };
    }

    assert!(!leftover, "the background member survived settlement");
    assert_settlement(requests.join().unwrap(), "done");
    assert!(!state.path().join("runs/background.json").exists());
}

#[test]
fn wrap_refuses_board_key() {
    let state = State::new();
    let api = Api::new();
    let key = format!("fixture-board-{}", std::process::id());
    let mut wrapper = Running(
        wrap(&state, &api, "board-key", "5")
            .env("FLOW_BOARD_KEY", &key)
            .args(["--", "/bin/sh", "-c", "touch started"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    let status = until(Instant::now() + Duration::from_secs(1), || {
        let status = wrapper.0.try_wait().unwrap();
        assert!(
            matches!(api.listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "wrapper contacted Paperclip with FLOW_BOARD_KEY set"
        );
        status
    });
    assert_eq!(status.code(), Some(2));
    assert!(!state.path().join("started").exists());

    let stdout = std::io::read_to_string(wrapper.0.stdout.take().unwrap()).unwrap();
    let stderr = std::io::read_to_string(wrapper.0.stderr.take().unwrap()).unwrap();

    assert!(stdout.is_empty());
    assert!(stderr.contains("FLOW_BOARD_KEY"));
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
            .args(["--", "/bin/sh", "-c", "/usr/bin/top -l 2 -s 1 >/dev/null"])
            .spawn()
            .unwrap(),
    );

    assert!(wrapper.wait().success());
    assert_settlement(requests.join().unwrap(), "done");
}

#[test]
fn wrap_settles_when_run_file_cannot_be_written() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(2);
    fs::write(state.path().join("runs"), "not a directory").unwrap();
    let mut wrapper = Running(
        wrap(&state, &api, "no-record", "5")
            .args(["--", "/bin/sh", "-c", "touch started"])
            .spawn()
            .unwrap(),
    );

    assert_eq!(wrapper.wait().code(), Some(1));
    assert!(!state.path().join("started").exists());
    until(Instant::now() + Duration::from_secs(1), || {
        requests.is_finished().then_some(())
    });
    assert_settlement(requests.join().unwrap(), "blocked");
}

#[test]
fn binaries_show_help_on_stdout() {
    for binary in [WRAP, WATCHDOG] {
        for option in ["--help", "-h"] {
            let output = Command::new(binary).arg(option).output().unwrap();
            assert!(output.status.success());
            assert!(output.stdout.starts_with(b"usage:"));
            assert!(output.stderr.is_empty());
        }
    }
}

#[test]
fn publish_lock() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(4);
    let publish = "test -z \"${PAPERCLIP_API_KEY+x}${FLOW_BOARD_KEY+x}\" && set -- $(ps -o pgid= -p $$) && test \"$1\" -eq \"$(cat leader-$PAPERCLIP_RUN_ID)\" && mkdir publishing && trap 'rmdir publishing' EXIT && echo start >> order && /bin/sleep 0.1 && echo end >> order";

    let mut wrappers: Vec<_> = ["first", "second"]
        .into_iter()
        .map(|run| {
            let command = [
                "--publish",
                publish,
                "--",
                "/bin/sh",
                "-c",
                "echo $$ > leader-$PAPERCLIP_RUN_ID",
            ];

            Running(wrap(&state, &api, run, "5").args(command).spawn().unwrap())
        })
        .collect();

    assert!(wrappers.iter_mut().all(|wrapper| wrapper.wait().success()));
    assert_eq!(
        fs::read_to_string(state.path().join("order")).unwrap(),
        "start\nend\nstart\nend\n"
    );
    assert_eq!(
        requests
            .join()
            .unwrap()
            .iter()
            .filter(|request| request.body == json!({"status":"done"}))
            .count(),
        2
    );
}

#[test]
fn watchdog_dead_wrapper() {
    let state = State::new();
    let api = Api::new();
    let mut wrapper = Running(
        wrap(&state, &api, "abandoned", "15")
            .args(["--", "/bin/sh", "-c", LIVE_TREE])
            .spawn()
            .unwrap(),
    );

    let pids = pids(&state);
    until(Instant::now() + Duration::from_secs(1), || {
        state
            .path()
            .join("runs/abandoned.json")
            .is_file()
            .then_some(())
    });

    wrapper.0.kill().unwrap();
    wrapper.wait();
    let mut watchdog = Running(watchdog(&state).arg("once").spawn().unwrap());
    assert!(watchdog.wait().success());
    assert_stopped(&pids);

    let needs: Value =
        serde_json::from_slice(&fs::read(state.path().join("needs-you.json")).unwrap()).unwrap();
    let entries = needs.as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["run_id"], "abandoned");
    assert!(state.path().join("runs/abandoned.json.settled").is_file());
}

#[test]
fn watchdog_free() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(1);

    let mut watchdog = Running(
        watchdog(&state)
            .args([
                "free",
                "issue-A",
                "--api-url",
                &api.url,
                "--agent-id",
                "agent-A",
            ])
            .spawn()
            .unwrap(),
    );

    assert!(watchdog.wait().success());
    let requests = requests.join().unwrap();
    assert_eq!(requests[0].line, "PATCH /api/issues/issue-A HTTP/1.1");
    assert_eq!(requests[0].body, json!({"status": "todo"}));
    assert_eq!(
        api.listener.accept().err().unwrap().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
