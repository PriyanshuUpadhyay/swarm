use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::PathBuf,
    process::{Child, Command, Output, Stdio},
    time::{Duration, Instant},
};
use swarm::providers::Provider;

const SCREEN: &str = "────────────────────────────────────────\n Bash command\n\n touch /tmp/work/probe.txt\n Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and always allow access to /tmp/work from this project\n   3. Yes, and switch to auto mode · auto mode handles these prompts for you\n   4. No\n\n Esc to cancel · Tab to amend\n";

struct Fixture {
    home: PathBuf,
    session: String,
}

impl Fixture {
    fn new() -> Self {
        let home = std::env::temp_dir().join(format!("swarm-permission-{}", uuid::Uuid::now_v7()));
        let root = home.join(".swarm");
        fs::create_dir_all(root.join("adapters")).unwrap();
        fs::write(root.join("swarm-home"), "swarm\n").unwrap();
        fs::write(home.join("screen"), SCREEN).unwrap();
        fs::write(root.join("adapters/fixture.conf"),
            "self = printf worker-pane\nspawn = true\nring = true\nlist = printf 'worker-pane sh\\n'\nclose = true\ncapture = cat \"$HOME/screen\"\nscreen = cat \"$HOME/screen\"\nkey = printf '%s\\n' \"$SWARM_KEY\" >> \"$HOME/keys\"\n").unwrap();
        let connection = swarm::store::open(&root.join("swarm.db")).unwrap();
        let session = swarm::store::create_session(
            &connection,
            swarm::message::TalkMode::Lane,
            &home,
            None,
            Some("fixture"),
        )
        .unwrap();
        swarm::store::add_agent(&connection, &session, "worker", "chat").unwrap();
        swarm::store::set_provider(&connection, &session, "worker", Provider::Claude).unwrap();
        swarm::store::set_pane(&connection, &session, "worker", "worker-pane").unwrap();
        Self { home, session }
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_swarm"));
        command
            .env_clear()
            .env("HOME", &self.home)
            .env("SWARM_HOME", &self.home)
            .env("SWARM_SESSION_ID", &self.session)
            .env("SWARM_ADAPTER", "fixture")
            .env("PATH", "/usr/bin:/bin")
            .current_dir(&self.home)
            .args(args);
        command
    }

    fn payload(&self) -> Value {
        json!({"hook_event_name":"PermissionRequest", "prompt_id":"native-prompt", "tool_name":"Bash",
        "tool_input":{"command":"touch /tmp/work/probe.txt"},
        "permission_suggestions":[
            {"type":"addDirectories", "directories":["/tmp/work"], "destination":"session"},
            {"type":"setMode", "mode":"acceptEdits", "destination":"session"}
        ]})
    }

    fn hook(&self, payload: &Value) -> RunningHook {
        let mut child = self
            .command(&["hook", "claude"])
            .env("SWARM_AGENT_ID", "worker")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.to_string().as_bytes())
            .unwrap();
        RunningHook(Some(child))
    }

    fn wait_for_request(&self, hook: &mut RunningHook) {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if self.request_file().is_some() {
                return;
            }
            if let Some(status) = hook.0.as_mut().unwrap().try_wait().unwrap() {
                panic!("permission hook exited without waiting: {status}");
            }
            assert!(
                Instant::now() < deadline,
                "hook did not register its permission request"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn request_file(&self) -> Option<PathBuf> {
        let folder = self
            .home
            .join(".swarm/runs")
            .join(&self.session)
            .join("permission");
        fs::read_dir(folder)
            .ok()?
            .filter_map(Result::ok)
            .map(|entry| entry.path().join("request.json"))
            .find(|path| path.is_file())
    }

    fn prompt(&self) -> Value {
        let output = self.command(&["agents", "--json"]).output().unwrap();
        assert!(output.status.success(), "{output:?}");
        let listing: Value = serde_json::from_slice(&output.stdout).unwrap();
        listing["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["id"] == "worker")
            .unwrap()["prompt"]
            .clone()
    }

    fn answer(&self, prompt: &Value, choice: &str) -> Output {
        self.command(&["answer", "worker", prompt["id"].as_str().unwrap(), choice])
            .output()
            .unwrap()
    }

    fn assert_no_keys(&self) {
        assert!(
            !self.home.join("keys").exists(),
            "an answer sent terminal keys"
        );
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.home);
    }
}

struct RunningHook(Option<Child>);

impl RunningHook {
    fn output(mut self) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        while self.0.as_mut().unwrap().try_wait().unwrap().is_none() {
            assert!(Instant::now() < deadline, "hook did not consume the answer");
            std::thread::sleep(Duration::from_millis(20));
        }
        let output = self.0.take().unwrap().wait_with_output().unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(output.stderr.is_empty(), "{output:?}");
        serde_json::from_slice(&output.stdout).unwrap()
    }
}

impl Drop for RunningHook {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

#[test]
fn a_permission_without_a_waiting_hook_keeps_the_key_path() {
    let fixture = Fixture::new();
    let prompt = fixture.prompt();
    assert!(fixture.answer(&prompt, "0").status.success());
    assert_eq!(
        fs::read_to_string(fixture.home.join("keys")).unwrap(),
        "1\n"
    );
}

#[test]
fn an_agent_pane_cannot_answer_a_waiting_hook() {
    let fixture = Fixture::new();
    let mut hook = fixture.hook(&fixture.payload());
    fixture.wait_for_request(&mut hook);
    let prompt = fixture.prompt();
    let answer = fixture
        .command(&["answer", "worker", prompt["id"].as_str().unwrap(), "0"])
        .env("TMUX_PANE", "%1")
        .output()
        .unwrap();
    assert!(!answer.status.success());
    assert!(String::from_utf8_lossy(&answer.stderr).contains("only the owner"));
    fixture.assert_no_keys();
}

#[test]
fn two_owner_answers_have_exactly_one_winner() {
    let fixture = Fixture::new();
    let mut hook = fixture.hook(&fixture.payload());
    fixture.wait_for_request(&mut hook);
    let prompt = fixture.prompt();
    let barrier = std::sync::Barrier::new(3);
    let (allow, deny) = std::thread::scope(|scope| {
        let allow = scope.spawn(|| {
            barrier.wait();
            fixture.answer(&prompt, "0")
        });
        let deny = scope.spawn(|| {
            barrier.wait();
            fixture.answer(&prompt, "3")
        });
        barrier.wait();
        (allow.join().unwrap(), deny.join().unwrap())
    });
    assert_ne!(
        allow.status.success(),
        deny.status.success(),
        "allow {allow:?}; deny {deny:?}"
    );
    let behavior = if allow.status.success() {
        "allow"
    } else {
        "deny"
    };
    assert_eq!(
        hook.output()["hookSpecificOutput"]["decision"]["behavior"],
        behavior
    );
    fixture.assert_no_keys();
}
