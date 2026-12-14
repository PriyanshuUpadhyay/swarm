// Owner answers, keys, and prompt state tests.

use super::*;
use swarm::providers::Provider;

/// A session with a chair and one child on a fake adapter whose screen is `$HOME/screen` and
/// whose `key` verb appends to `$HOME/keys`. Its history is the same screen. `key_then` runs after each key, to change the screen.
pub(super) fn answer_session(home: &Path, key_then: &str) -> String {
    // The default chat profile runs claude.
    tool(home, "claude", "true");
    std::fs::create_dir_all(home.join(".swarm/adapters")).unwrap();
    std::fs::write(
        home.join(".swarm/adapters/fake.conf"),
        format!(
            "self = if test \"$SWARM_AGENT_ID\" = seat; then printf pane; else printf chair; fi\nspawn = printf pane\nring = true\nlist = printf 'pane claude\\n'\n\
             close = true\ncapture = cat \"$HOME/screen\"\nscreen = cat \"$HOME/screen\"\n\
             key = printf '%s\\n' \"$SWARM_KEY\" >> \"$HOME/keys\"; {key_then}\n"
        ),
    )
    .unwrap();
    let fake = [("SWARM_ADAPTER", "fake")];
    let session = swarm(home, &fake, &["session", "new", "lane"]);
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
    for args in [
        &["agent", "add", "orchestrator", "orchestrator"][..],
        &["launch", "seat", "chat"],
    ] {
        let output = swarm(home, &chair, args);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
    }
    session
}

pub(super) fn listed_prompt(home: &Path, session: &str) -> serde_json::Value {
    let chair = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session),
        ("SWARM_AGENT_ID", "orchestrator"),
    ];
    let output = swarm(home, &chair, &["agents", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let list: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
    list["agents"]
        .as_array()
        .unwrap()
        .iter()
        .find(|agent| agent["id"] == "seat")
        .unwrap()["prompt"]
        .clone()
}

const ARROWS: &str =
    "● Checking the folder.\n Do you want to proceed?\n > Yes\n   No\n tab amend\n";
const FOLDER_TRUST: &str =
    "  Trust this folder?\n\n› 1. Trust and continue\n  2. Back\n\n  enter continue · esc back\n";

#[test]
fn the_owner_answers_a_listed_question_with_its_choice_key() {
    let home = scratch("answer");
    // The answer closes the dialog, and Claude's input box comes back.
    let idle = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/screens/claude-idle.txt"
    );
    let session = answer_session(&home, &format!("cp '{idle}' \"$HOME/screen\""));
    std::fs::write(home.join("screen"), PERMISSION).unwrap();
    let prompt = listed_prompt(&home, &session);
    assert_eq!(prompt["choices"], serde_json::json!(["Yes", "No"]));
    let id = prompt["id"].as_str().unwrap().to_string();
    let app = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "orchestrator"),
    ];
    let keys = || std::fs::read_to_string(home.join("keys")).unwrap_or_default();

    // Inside an agent pane nobody answers for the owner.
    let mut in_pane = app.to_vec();
    in_pane.push(("TMUX_PANE", "%9"));
    let output = swarm(&home, &in_pane, &["answer", "seat", &id, "1"]);
    assert!(
        stderr(&output).contains("only the owner answers"),
        "{}",
        stderr(&output)
    );
    // A stale id and a missing choice send nothing.
    let output = swarm(&home, &app, &["answer", "seat", "0000000000000000", "1"]);
    assert!(
        stderr(&output).contains("the question changed"),
        "{}",
        stderr(&output)
    );
    let output = swarm(&home, &app, &["answer", "seat", &id, "2"]);
    assert!(
        stderr(&output).contains("no choice 2"),
        "{}",
        stderr(&output)
    );
    assert_eq!(keys(), "");

    // The digit picks the choice; the screen moves on, so no Enter follows.
    let output = swarm(&home, &app, &["answer", "seat", &id, "1"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(keys(), "2\n");
    assert_eq!(listed_prompt(&home, &session), serde_json::Value::Null);
}

#[test]
fn an_arrow_answer_sends_enter_only_once_the_cursor_moved() {
    let home = scratch("answer-arrows");
    let session = answer_session(&home, "cp \"$HOME/moved\" \"$HOME/screen\"");
    std::fs::write(home.join("screen"), ARROWS).unwrap();
    std::fs::write(
        home.join("moved"),
        ARROWS.replace(" > Yes\n   No", "   Yes\n > No"),
    )
    .unwrap();
    let id = listed_prompt(&home, &session)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let app = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "orchestrator"),
    ];
    let output = swarm(&home, &app, &["answer", "seat", &id, "1"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(home.join("keys")).unwrap(),
        "Down\nEnter\n"
    );

    // A cursor left on another choice means the screen took some other key: no Enter.
    std::fs::remove_file(home.join("keys")).unwrap();
    std::fs::write(home.join("screen"), ARROWS).unwrap();
    std::fs::write(home.join("moved"), ARROWS).unwrap();
    let output = swarm(&home, &app, &["answer", "seat", &id, "1"]);
    assert!(stderr(&output).contains("changed"), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(home.join("keys")).unwrap(),
        "Down\n"
    );
}

#[test]
fn the_owner_presses_only_up_and_ctrl_u_in_an_agent_pane() {
    let home = scratch("key");
    let session = answer_session(&home, "true");
    let app = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "orchestrator"),
    ];
    let keys = || std::fs::read_to_string(home.join("keys")).unwrap_or_default();

    let mut in_pane = app.to_vec();
    in_pane.push(("TMUX_PANE", "%2"));
    let output = swarm(&home, &in_pane, &["key", "seat", "Up"]);
    assert!(
        stderr(&output).contains("only the owner presses keys"),
        "{}",
        stderr(&output)
    );
    // Escape and C-c stop the agent's turn.
    for key in ["Escape", "C-c"] {
        let output = swarm(&home, &app, &["key", "seat", key]);
        assert!(
            stderr(&output).contains("only Up and C-u"),
            "{key}: {}",
            stderr(&output)
        );
    }
    assert_eq!(keys(), "");

    for key in ["Up", "C-u"] {
        let output = swarm(&home, &app, &["key", "seat", key]);
        assert!(output.status.success(), "{key}: {}", stderr(&output));
    }
    assert_eq!(keys(), "Up\nC-u\n");
}

#[test]
fn a_folder_trust_screen_that_nothing_closes_above_gets_a_screen_card() {
    let home = scratch("answer-trust");
    let session = answer_session(&home, "true");
    let connection = swarm::store::open(&home.join(".swarm/swarm.db")).unwrap();
    swarm::store::set_provider(&connection, &session, "seat", Provider::Codex).unwrap();
    std::fs::write(home.join("screen"), FOLDER_TRUST).unwrap();
    // No row above proves where the question starts, so it is not read as choices.
    let prompt = listed_prompt(&home, &session);
    assert_eq!(prompt["screen"], true, "{prompt}");
    assert!(
        prompt["question"]
            .as_str()
            .unwrap()
            .contains("Trust this folder?")
    );
    let app = chair(&session);
    let id = prompt["id"].as_str().unwrap();
    let output = swarm(&home, &app, &["answer", "seat", id, "2"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(home.join("keys")).unwrap(),
        "Enter\n"
    );

    // History is unavailable when the card is listed, then recovers before the answer.
    std::fs::remove_file(home.join("keys")).unwrap();
    let conf = home.join(".swarm/adapters/fake.conf");
    let fake = std::fs::read_to_string(&conf).unwrap().replace(
        "capture = cat \"$HOME/screen\"",
        "capture = cat \"$HOME/history\"",
    );
    std::fs::write(conf, fake).unwrap();
    let screen = FOLDER_TRUST.replace("this folder", "project1");
    std::fs::write(home.join("screen"), &screen).unwrap();
    let fallback = listed_prompt(&home, &session);
    assert_eq!(fallback["screen"], true, "{fallback}");
    let id = fallback["id"].as_str().unwrap();

    let capture = |rows: &str| {
        std::fs::write(home.join("history"), format!("────────\n{rows}")).unwrap();
    };
    capture(&screen);
    assert_eq!(
        listed_prompt(&home, &session)["choices"],
        serde_json::json!(["Trust and continue", "Back"])
    );

    for changed in [
        FOLDER_TRUST.to_owned(),
        screen.replace("project1", "project2"),
    ] {
        capture(&changed);
        std::fs::write(home.join("screen"), changed).unwrap();
        let output = swarm(&home, &app, &["answer", "seat", id, "0"]);
        assert!(!output.status.success());
        assert!(!home.join("keys").exists());
    }

    // The pane can redraw between the screen read and the later capture.
    std::fs::write(home.join("screen"), &screen).unwrap();
    capture(&screen.replace("project1", "project2"));
    let output = swarm(&home, &app, &["answer", "seat", id, "2"]);
    assert!(!home.join("keys").exists());
    assert!(!output.status.success());

    // On the original screen the old card's third button still means Enter.
    capture(&screen);
    let output = swarm(&home, &app, &["answer", "seat", id, "2"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(home.join("keys")).unwrap(),
        "Enter\n"
    );
}

#[test]
fn a_second_answer_to_the_same_pane_is_refused_and_sends_nothing() {
    let home = scratch("answer-lock");
    let session = answer_session(&home, "true");
    std::fs::write(home.join("screen"), PERMISSION).unwrap();
    let id = listed_prompt(&home, &session)["id"]
        .as_str()
        .unwrap()
        .to_string();
    let app = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "orchestrator"),
    ];
    // Another answer to this pane holds its lock.
    let held = std::fs::File::create(home.join(".swarm/answer-pane.lock")).unwrap();
    held.lock().unwrap();
    let output = swarm(&home, &app, &["answer", "seat", &id, "0"]);
    assert!(
        stderr(&output).contains("still being sent"),
        "{}",
        stderr(&output)
    );
    assert!(!home.join("keys").exists());
    drop(held);
    let output = swarm(&home, &app, &["answer", "seat", &id, "0"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(std::fs::read_to_string(home.join("keys")).unwrap(), "1\n");
}

#[test]
fn a_seat_with_no_provider_has_no_state_from_the_screen() {
    let home = scratch("no-provider");
    let session = answer_session(&home, "true");
    let connection = swarm::store::open(&home.join(".swarm/swarm.db")).unwrap();
    connection
        .execute("UPDATE agent SET provider = NULL WHERE id = 'seat'", [])
        .unwrap();
    let chair = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "orchestrator"),
    ];
    let seat = |screen: &str| {
        std::fs::write(home.join("screen"), screen).unwrap();
        let output = swarm(&home, &chair, &["agents", "--json"]);
        assert!(output.status.success(), "{}", stderr(&output));
        let list: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        list["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["id"] == "seat")
            .unwrap()
            .clone()
    };
    // A text screen (tmux) needs a known provider to be read, so the state stays unset.
    let text = seat(PERMISSION);
    assert_eq!(text["state"], serde_json::Value::Null);
    assert_eq!(text["prompt"], serde_json::Value::Null);
}
