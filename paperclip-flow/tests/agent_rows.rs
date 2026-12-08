//! The setup rows of Phase 1c, `agent_user` and `box`, through the library entry, with a stand-in
//! flow-wrap at the process boundary.
#![cfg(target_os = "macos")]

mod common;

use common::{TempDir, base_config, executable};
use paperclip_flow::setup::{self, Checks, Env, Step};
use serde_json::json;
use std::{
    fs,
    time::{Duration, Instant},
};

fn deadline() -> Instant {
    Instant::now() + Duration::from_secs(10)
}

/// serve reaches the agent user only through flow-wrap's two read-backs, never through sudo; the
/// box row waits for the agent user and then keeps the probe's failed check.
#[test]
fn the_agent_user_and_box_rows_run_only_flow_wraps_read_backs() {
    let dir = TempDir::new();
    let state = dir.path().join("flow");
    fs::create_dir(&state).unwrap();
    let mut config = base_config();
    // Closed loopback ports: the Paperclip and proxy rows fail at once.
    config["paperclip_api_url"] = "http://127.0.0.1:9".into();
    config["agent_api_url"] = "http://127.0.0.1:10".into();
    fs::write(state.join("config.json"), config.to_string()).unwrap();

    // No launchd job and no keychain read: the rows above the two fail before they need one.
    let env = Env {
        keychain: None,
        launchctl: "/usr/bin/false".into(),
        curl: "/usr/bin/false".into(),
        expose: "/usr/bin/false".into(),
        flow_bin: dir.path().join("flow-bin/bin"),
    };
    fs::create_dir_all(&env.flow_bin).unwrap();
    let (log, answer) = (dir.path().join("wrap.log"), dir.path().join("answer"));
    fs::write(
        &answer,
        "agent user: agent user is not set up; run agent-user.sh install",
    )
    .unwrap();
    let probe = json!({"ok": false, "checks": [
        {"name": "paperclip", "ok": true, "seen": "could not connect"},
        {"name": "proxy", "ok": false, "seen": "no answer; want HTTP 401"},
    ]});
    executable(
        &env.flow_bin.join("flow-wrap"),
        &format!(
            "echo \"$@\" >> '{}'\ncase $3 in\n--check-agent-user) cat '{}'; grep -qx 'agent user: ok' '{1}' ;;\n\
             --probe) echo '{probe}'; exit 1 ;;\nesac",
            log.display(),
            answer.display(),
        ),
    );

    let checks = Checks::default();
    let row = |id| {
        let rows = setup::read(&state, &env, &checks, deadline());
        let row = rows.into_iter().find(|row| row.id == id).unwrap();
        (row.state, row.detail, row.action.map(|(step, _)| step))
    };
    use setup::State::{Down, NeedsAction, Ok, Waiting};

    let set_up = Some("agent_user");
    assert_eq!(
        row("agent_user"),
        (NeedsAction, "Not set up".into(), set_up)
    );
    let waits = (Waiting, "Set up the agent user first".into(), None);
    assert_eq!(row("box"), waits);

    fs::write(&answer, "agent user: ok").unwrap();
    setup::act(&state, &env, &checks, Step::Box, deadline()).unwrap();
    assert_eq!(row("agent_user").0, Ok);
    let failed = "proxy: no answer; want HTTP 401";
    assert_eq!(row("box"), (Down, failed.into(), Some("box")));

    let state = state.display();
    let check = format!("--state-dir {state} --check-agent-user\n");
    let probe = format!("--state-dir {state} --probe\n");
    let expected = [&check, &check, &probe, &check, &check]
        .map(String::as_str)
        .concat();
    assert_eq!(fs::read_to_string(log).unwrap(), expected);
}
