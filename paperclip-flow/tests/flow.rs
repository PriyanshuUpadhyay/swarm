use common::TempDir;
use paperclip_flow::{cli, needs, paperclip::BOARD_KEY_ENV, runfile};
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};

mod common;

#[path = "flow/kill_switch.rs"]
mod kill_switch;

const WRAP: &str = env!("CARGO_BIN_EXE_flow-wrap");
const WATCHDOG: &str = env!("CARGO_BIN_EXE_flow-watchdog");
const PROJECT: &str = "project-A";
const TREE_LIMIT: usize = 2;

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

fn watchdog(state: &State) -> Command {
    let mut command = Command::new(WATCHDOG);
    command
        .current_dir(state.path())
        .env_clear()
        .args([cli::STATE_DIR, "."]);
    command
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
