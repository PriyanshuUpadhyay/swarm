// Pane spawning, command execution, and exit tests.

use super::*;

#[test]
fn a_session_whose_adapter_is_gone_keeps_history_but_reports_no_live_panes() {
    let home = scratch("gone-adapter");
    assert!(swarm(&home, &[], &["init"]).status.success());
    let db = swarm::store::open(&home.join(".swarm/swarm.db")).unwrap();
    let name = "gone";
    let session =
        swarm::store::create_session(&db, swarm::message::TalkMode::Lane, &home, None, Some(name))
            .unwrap();
    swarm::store::add_agent(&db, &session, "orchestrator", "orchestrator").unwrap();
    swarm::store::set_pane(&db, &session, "orchestrator", "old-pane").unwrap();
    let output = swarm(&home, &[], &["sessions", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let history: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(
        history["sessions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|row| row["id"] == session && row["adapter"] == name)
    );
    let output = swarm(&home, &[], &["agents", "--json", "--all"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let listings: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(listings[&session]["agents"][0]["alive"], false);
    assert_eq!(listings[&session]["attachable"], false);
    std::fs::remove_dir_all(home).unwrap();
}

#[test]
fn a_child_agent_cannot_launch() {
    let home = scratch("child");
    std::fs::create_dir_all(home.join(".swarm/adapters")).unwrap();
    std::fs::write(
        home.join(".swarm/adapters/fake.conf"),
        "self = printf chair\nspawn = touch \"$HOME/spawned\"; printf pane\nring = true\nlist = true\nclose = true\ncapture = true\n",
    )
    .unwrap();
    let session = swarm(
        &home,
        &[("SWARM_ADAPTER", "fake")],
        &["session", "new", "lane"],
    );
    assert!(session.status.success(), "{}", stderr(&session));
    let session = String::from_utf8(session.stdout)
        .unwrap()
        .trim()
        .to_string();
    let child = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "cl-seat-1"),
    ];
    let output = swarm(&home, &child, &["launch", "grandchild", "review.deep"]);
    assert!(!output.status.success(), "launch passed");
    assert!(
        stderr(&output).contains("a child agent cannot launch agents"),
        "{}",
        stderr(&output)
    );
    assert!(!home.join("spawned").exists());
}

/// `swarm spawn` is gone; a caller gets the launch form instead of a raw pane (ADR 0163).
#[test]
fn spawn_is_refused_with_the_launch_form() {
    let home = scratch("spawn-removed");
    let output = swarm(&home, &[], &["spawn", "a", "b", "--", "true"]);
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("spawn was removed"),
        "{}",
        stderr(&output)
    );
}

#[test]
fn claude_launch_uses_shared_chats_and_bypasses_shell_functions() {
    let (home, session, cwd) = account_launch_fixture("launch-env");
    tool(
        &home,
        "claude",
        r#"if [ "$*" = 'auth status' ]; then echo '{"loggedIn":true}'; else /usr/bin/env > "$HOME/launch-env"; fi"#,
    );
    let output = swarm(
        &home,
        &[
            ("SWARM_ADAPTER", "fake"),
            ("SWARM_SESSION_ID", &session),
            ("SWARM_AGENT_ID", "orchestrator"),
        ],
        &[
            "launch",
            "seat",
            "review.deep",
            "--provider",
            "claude",
            "--account",
            "work",
            "--cwd",
            &cwd,
        ],
    );
    assert!(output.status.success(), "{}", stderr(&output));
    let script = home.join(format!(".swarm/runs/{session}/seat.sh"));
    let output = Command::new("/bin/sh")
        .env_clear()
        .env("HOME", &home)
        .env(
            "PATH",
            format!("{}:/usr/bin:/bin", home.join("bin").display()),
        )
        .env("CLAUDE_CONFIG_DIR", "/wrong")
        .args([
            "-c",
            "claude() { echo wrong > \"$HOME/function-ran\"; }; . \"$1\"",
            "test",
            script.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{}", stderr(&output));
    let environment = std::fs::read_to_string(home.join("launch-env")).unwrap();
    assert!(
        !environment
            .lines()
            .any(|line| line.starts_with("CLAUDE_CONFIG_DIR=")),
        "{environment}"
    );
    assert!(
        environment.lines().any(|line| line
            == format!(
                "CLAUDE_SECURESTORAGE_CONFIG_DIR={}/.claude-work",
                home.display()
            )),
        "{environment}"
    );
    assert!(
        environment
            .lines()
            .any(|line| line == "AGENT_PROFILE_LABEL=work")
    );
    assert!(!home.join("function-ran").exists());
    // One `env` command and no subshell, `unset` or `export`, so a fish pane can run the line too.
    let script = std::fs::read_to_string(script).unwrap();
    let cli = script.split_once("; ").unwrap().1;
    assert!(
        cli.starts_with("'env' '-u' 'CLAUDE_CONFIG_DIR' "),
        "{script}"
    );
    assert!(
        !cli.contains("unset ") && !cli.contains("export "),
        "{script}"
    );
}

#[test]
fn exited_finds_its_own_pane_before_the_pane_is_stored() {
    let home = scratch("exited-own-pane");
    std::fs::create_dir_all(home.join(".swarm/adapters")).unwrap();
    std::fs::write(
        home.join(".swarm/adapters/fake.conf"),
        "self = printf pane-own\nspawn = printf pane-spawn\nring = true\nlist = true\nclose = true\ncapture = printf 'last words'\n",
    )
    .unwrap();
    let session = swarm(
        &home,
        &[("SWARM_ADAPTER", "fake")],
        &["session", "new", "lane"],
    );
    assert!(session.status.success(), "{}", stderr(&session));
    let session = String::from_utf8(session.stdout)
        .unwrap()
        .trim()
        .to_string();
    let connection = swarm::store::open(&home.join(".swarm/swarm.db")).unwrap();
    swarm::store::add_agent(&connection, &session, "orchestrator", "orchestrator").unwrap();
    swarm::store::set_pane(&connection, &session, "orchestrator", "pane-chair").unwrap();
    swarm::store::add_agent(&connection, &session, "seat", "coder").unwrap();
    let seat = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "seat"),
    ];
    let exited = swarm(&home, &seat, &["exited"]);
    assert!(exited.status.success(), "{}", stderr(&exited));
    assert_eq!(
        std::fs::read_to_string(home.join(format!(".swarm/runs/{session}/seat.log"))).unwrap(),
        "last words"
    );
    let unknown = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "ghost"),
    ];
    let refused = swarm(&home, &unknown, &["exited"]);
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("no agent ghost"),
        "{}",
        stderr(&refused)
    );
}

/// A second launch of a live seat's id is refused before it writes anything, so the live seat's
/// launch script stays as it was.
#[test]
fn a_refused_duplicate_launch_leaves_the_live_seats_script() {
    let home = scratch("duplicate-script");
    tool(&home, "claude", "true");
    std::fs::create_dir_all(home.join(".swarm/adapters")).unwrap();
    std::fs::write(
        home.join(".swarm/adapters/fake.conf"),
        "self = printf chair\nspawn = printf pane-spawn\nring = true\nlist = true\nclose = true\ncapture = true\n",
    )
    .unwrap();
    let session = swarm(
        &home,
        &[("SWARM_ADAPTER", "fake")],
        &["session", "new", "lane"],
    );
    assert!(session.status.success(), "{}", stderr(&session));
    let session = String::from_utf8(session.stdout)
        .unwrap()
        .trim()
        .to_string();
    let chair = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "orchestrator"),
    ];
    let first = swarm(&home, &chair, &["launch", "seat", "chat"]);
    assert!(first.status.success(), "{}", stderr(&first));
    let script = home.join(format!(".swarm/runs/{session}/seat.sh"));
    let before = std::fs::read_to_string(&script).unwrap();
    let second = swarm(
        &home,
        &chair,
        &["launch", "seat", "chat", "--", "--verbose"],
    );
    assert!(!second.status.success());
    assert_eq!(std::fs::read_to_string(&script).unwrap(), before);
}
