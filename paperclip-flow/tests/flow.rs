use common::{Running, TempDir};
use paperclip_flow::{
    cli, group, needs,
    needs::NO_BOUNDARY,
    paperclip::{BOARD_KEY_ENV, adapter_env, issue},
    publish_env, runfile,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

mod common;

#[path = "flow/agent_copy.rs"]
mod agent_copy;
#[path = "flow/agent_login.rs"]
mod agent_login;
#[path = "flow/boundary.rs"]
mod boundary;
#[path = "flow/held_push.rs"]
mod held_push;
#[path = "flow/kill_switch.rs"]
mod kill_switch;
#[path = "flow/paperclip_api.rs"]
mod paperclip_api;
#[path = "flow/publish.rs"]
mod publish;
#[path = "flow/push_token.rs"]
mod push_token;
#[path = "flow/run_folder.rs"]
mod run_folder;
#[path = "flow/work_folder.rs"]
mod work_folder;

use agent_copy::*;
use paperclip_api::*;

const WRAP: &str = env!("CARGO_BIN_EXE_flow-wrap");
const WATCHDOG: &str = env!("CARGO_BIN_EXE_flow-watchdog");
const AGENT: &str = "agent-A";
const ISSUE: &str = "issue-A";
const PROJECT: &str = "project-A";
const TREE_LIMIT: usize = 2;
const STARTED: &str = "started";
/// How long a test waits for a step that a run takes at once, such as a file that it writes.
const WAIT: Duration = Duration::from_secs(5);
/// How long a test waits for a run's push to reach a remote that holds it.
const PUSH_WAIT: Duration = Duration::from_secs(10);
/// The GitHub owner of each trusted clone's origin, and of the owner's fork.
const ORG: &str = "example-org";
const FORK_OWNER: &str = "owner-fork";
/// The token of the fake gh's own login.
const GH_LOGIN: &str = "fixture-gh-token";

/// One loopback git server for the whole test process: the remote of each trusted clone, which
/// the fixed push reaches through `publish_loopback_port`. A watcher shell stops it and removes
/// its folder when the test process ends.
struct GitServer {
    root: PathBuf,
    port: u16,
    _watcher: std::process::Child,
}

fn git_server() -> &'static GitServer {
    static SERVER: std::sync::OnceLock<GitServer> = std::sync::OnceLock::new();
    SERVER.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("pcflow-git-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        let root = fs::canonicalize(root).unwrap();
        let (daemon, port) = paperclip_flow::scratch_git::daemon(&root).unwrap();

        let watch = format!(
            "while kill -0 {test} 2>/dev/null; do sleep 1; done; kill {daemon}; rm -rf '{root}'",
            test = std::process::id(),
            daemon = daemon.id(),
            root = root.display(),
        );
        let watcher = Command::new("/bin/sh")
            .args(["-c", &watch])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();

        GitServer {
            root,
            port,
            _watcher: watcher,
        }
    })
}

/// A stand-in for gh, which flow-wrap runs outside the box: `api repos/<org>/<repo> --jq
/// .permissions.push` writes the login that it got to the root's `gh-api-login` file (the token in
/// `$GH_CONFIG_DIR/hosts.yml`, else its own login) and, with a login, prints the root's `gh-push`
/// file (owner decision m16); `auth token` prints its `gh-token` file when there is one, and
/// `repo fork --remote --remote-name flow` makes the owner's fork on the git server and adds it as
/// the remote `flow`.
fn fake_gh(root: &Path, name: &str) -> String {
    format!(
        r#"case "$*" in
"api repos/{ORG}/{name} --jq .permissions.push")
  if [ -n "$GH_CONFIG_DIR" ]; then
    login=$(sed -n 's/^ *oauth_token: //p' "$GH_CONFIG_DIR/hosts.yml")
  else
    login=$(cat '{root}/gh-token' 2>/dev/null)
  fi
  printf '%s' "$login" > '{root}/gh-api-login'
  [ -n "$login" ] && cat '{root}/gh-push' ;;

"auth token --hostname github.com") [ -f '{root}/gh-token' ] && cat '{root}/gh-token' ;;

"repo fork --remote --remote-name flow")
  /usr/bin/git init -q --bare '{server}/{FORK_OWNER}/{name}.git' &&
  /usr/bin/git remote add flow 'https://github.com/{FORK_OWNER}/{name}.git' ;;
*) exit 1 ;;
esac"#,
        root = root.display(),
        server = git_server().root.display(),
    )
}

/// A scratch root with the Flow state folder and a stand-in owner home that holds the agent's work
/// folder, as flow-wrap requires.
struct State {
    root: TempDir,
    state: PathBuf,
    work: PathBuf,
    owner: PathBuf,
    proxy: Proxy,
}

/// A stand-in flow-proxy that answers every request with 200, so flow-wrap's proxy check passes.
struct Proxy {
    url: String,
    port: u16,
    stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Proxy {
    fn start() -> Self {
        let (listener, port) = listener();
        let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stopped = stop.clone();
        let thread = thread::spawn(move || {
            while !stopped.load(std::sync::atomic::Ordering::Relaxed) {
                let Ok((mut stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(10));
                    continue;
                };

                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
                let _ = stream.read(&mut [0; 4096]);
                send_response(&mut stream, "200 OK", "");
            }
        });

        Self {
            url: format!("http://127.0.0.1:{port}"),
            port,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        self.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl State {
    fn new() -> Self {
        let root = TempDir::new();
        // flow-wrap starts an agent only in a work folder inside the owner home.
        let [state, owner] = ["state", "owner"].map(|dir| root.path().join(dir));
        let work = owner.join("work");
        for dir in [&state, &owner, &work] {
            fs::create_dir(dir).unwrap();
        }

        // flow-wrap starts an agent only in a full git clone, and copies it for the agent; the
        // fixed push sends the agent's work to the clone's remote, a GitHub repo whose URL the
        // clone's own config sends to a bare repo of the git server.
        git(&work, &["init", "-q"]);
        git(&work, &["commit", "-q", "--allow-empty", "-m", "trusted"]);
        let name = repo_name(&root);

        git(
            &git_server().root,
            &["init", "-q", "--bare", &format!("{ORG}/{name}.git")],
        );
        let url = format!("https://github.com/{ORG}/{name}.git");
        git(&work, &["remote", "add", "origin", &url]);

        // The owner's gh login may push to the origin, unless a test says otherwise.
        let bin = root.path().join("bin");
        fs::create_dir(&bin).unwrap();
        common::executable(&bin.join("gh"), &fake_gh(root.path(), &name));
        fs::write(root.path().join("gh-token"), GH_LOGIN).unwrap();
        fs::write(root.path().join("gh-push"), "true\n").unwrap();

        let state = Self {
            root,
            state,
            work,
            owner,
            proxy: Proxy::start(),
        };
        state.route_github(git_server().port);
        state
    }

    fn work(&self) -> PathBuf {
        self.work.clone()
    }

    /// The trusted clone's own config sends each github.com URL to the git server at `port`,
    /// and only there.
    fn route_github(&self, port: u16) {
        // `--get-regexp` exits 1 when no key matches; any other failure stops the test.
        let keys = Command::new("/usr/bin/git")
            .current_dir(&self.work)
            .args(["config", "--name-only", "--get-regexp", r"^url\."])
            .output()
            .unwrap();
        assert!(matches!(keys.status.code(), Some(0 | 1)), "{keys:?}");
        let keys = String::from_utf8(keys.stdout).unwrap();
        for section in keys
            .lines()
            .filter_map(|key| key.strip_suffix(".insteadof"))
        {
            git(&self.work, &["config", "--remove-section", section]);
        }

        let route = format!("url.git://127.0.0.1:{port}/.insteadOf");
        git(&self.work, &["config", &route, "https://github.com/"]);
    }

    /// A remote that takes the push's connection and never answers, which holds the push.
    fn hold_remote(&self) -> TcpListener {
        let (hold, port) = listener();
        self.route_github(port);
        self.set_config(|config| config["publish_loopback_port"] = json!(port));
        hold
    }

    /// The name of the trusted clone's GitHub repo.
    fn repo_name(&self) -> String {
        repo_name(&self.root)
    }

    /// The trusted clone's remote, where the fixed push lands.
    fn remote(&self) -> PathBuf {
        git_server()
            .root
            .join(format!("{ORG}/{}.git", self.repo_name()))
    }

    /// The owner's fork, which an approval without push access makes.
    fn fork(&self) -> PathBuf {
        git_server()
            .root
            .join(format!("{FORK_OWNER}/{}.git", self.repo_name()))
    }

    /// flow-wrap's PATH: the fake gh first.
    fn path_env(&self) -> String {
        format!("{}:/usr/bin:/bin", self.root.path().join("bin").display())
    }

    fn owner(&self) -> PathBuf {
        self.owner.clone()
    }

    fn set_config(&self, set: impl FnOnce(&mut Value)) {
        let path = self.path().join("config.json");
        let mut config = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        set(&mut config);
        fs::write(path, config.to_string()).unwrap();
    }

    fn remove_config(&self, key: &str) {
        self.set_config(|config| drop(config.as_object_mut().unwrap().remove(key)));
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
            "agent_api_url": self.proxy.url,
            "publish_loopback_port": git_server().port,
        });
        fs::write(self.path().join("config.json"), config.to_string()).unwrap();
    }

    fn path(&self) -> &Path {
        &self.state
    }
}

/// Lines of `NAME=value` or `name value`, as `env` and the probe scripts write them.
fn pairs(text: &str) -> std::collections::BTreeMap<String, String> {
    text.lines()
        .filter_map(|line| line.split_once(['=', ' ']))
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .collect()
}

/// The name of a test's GitHub repo: its scratch root's folder name.
fn repo_name(root: &TempDir) -> String {
    root.path()
        .file_name()
        .unwrap()
        .to_str()
        .unwrap()
        .to_owned()
}

/// A nonblocking loopback listener on a free port.
fn listener() -> (TcpListener, u16) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    (listener, port)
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
    /// Only a hang guard: a publish run takes about 2 s alone, but over 8 s when the whole
    /// suite runs on a loaded host.
    fn wait(&mut self) -> ExitStatus {
        until(Instant::now() + Duration::from_secs(30), || {
            self.0.try_wait().unwrap()
        })
    }
}

fn wrap(state: &State, api: &Api, run: &str, limit: &str) -> Command {
    wrap_with(WRAP, state, api, run, limit)
}

/// Run git in a scratch repo, and check that it worked.
fn git(dir: &Path, args: &[&str]) -> String {
    paperclip_flow::scratch_git::git(dir, args).unwrap()
}

fn wrap_with(binary: &str, state: &State, api: &Api, run: &str, limit: &str) -> Command {
    let mut command = Command::new(binary);
    let out = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(agent_out(state, run))
        .unwrap();

    command
        .current_dir(state.work())
        .arg(cli::STATE_DIR)
        .arg(state.path())
        .args([cli::TIME_LIMIT_SECS, limit])
        .env_clear()
        .env("HOME", state.owner())
        .env(adapter_env::API_URL, &api.url)
        .env(
            adapter_env::API_KEY,
            format!("test-{}-{run}", std::process::id()),
        )
        .env(adapter_env::RUN_ID, run)
        .env(adapter_env::AGENT_ID, AGENT)
        .env("PATH", state.path_env())
        .stdout(out);

    command
}

fn shell(script: &str) -> [&str; 4] {
    [cli::COMMAND_START, "/bin/sh", "-c", script]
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

/// Run `wrapper` with a command that marks its start, and check that flow-wrap refused the start
/// with `kind` and `cause`: exit 1, no start, the issue blocked, the run settled `not_started`
/// with no command start, and no run folder.
fn assert_refused(state: &State, api: &Api, mut wrapper: Command, kind: &str, cause: &str) {
    let requests = api.serve(4);
    let run_id = wrapper
        .get_envs()
        .find(|(name, _)| *name == adapter_env::RUN_ID)
        .and_then(|(_, value)| value?.to_str())
        .unwrap()
        .to_owned();
    let mut wrapper = Running(wrapper.args(shell(&mark_started())).spawn().unwrap());

    assert_eq!(wrapper.wait().code(), Some(1), "{run_id}");
    assert!(!started(state, &run_id), "{run_id}");
    assert_settlement(requests.join().unwrap(), issue::BLOCKED);

    let run = settled_run(state, &run_id);
    assert_eq!(run["settled"]["outcome"], "not_started");
    assert!(run["cmd_started_unix_secs"].is_null());
    let entries = needs::list(state.path()).unwrap();
    let entry = entries
        .iter()
        .find(|entry| entry["run_id"] == run_id.as_str());
    assert_eq!(entry.unwrap()["kind"], kind, "{run_id}");
    assert_eq!(entry.unwrap()["cause"], cause, "{run_id}");
    assert!(
        !runfile::home(state.path(), &run_id).unwrap().exists(),
        "{run_id}"
    );
}

/// Owner decision: a settled run leaves no run folder.
fn assert_run_folder_gone(state: &State, run: &str) {
    let home = runfile::home(state.path(), run).unwrap();
    assert!(!home.exists(), "the run folder of {run} outlived the run");
}

fn settled_run(state: &State, run: &str) -> Value {
    let path = runfile::path(state.path(), run).unwrap();
    assert!(!path.exists());
    serde_json::from_reader(fs::File::open(runfile::settled(&path)).unwrap()).unwrap()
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
