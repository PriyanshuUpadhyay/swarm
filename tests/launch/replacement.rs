//! Failed profile workers restart on the next runner without losing their seat.

use super::*;
use sha2::{Digest, Sha256};

const FAILURE_DETAIL: &str = "quota exhausted";

fn failed_profile_worker(name: &str) -> (Home, String, rusqlite::Connection, i64) {
    let home = scratch(name);
    let env = trust_session(&home);
    let session = env[1].1.clone();
    tool(&home, "pi", "true");
    tool(&home, "agy", "true");
    std::fs::write(
        home.join(".swarm/profiles.json"),
        r#"{"version":1,"profiles":[
            {"name":"chat","runners":[{"provider":"claude","model":"opus","effort":"high"}]},
            {"name":"review.deep","runners":[
                {"provider":"pi","model":"anthropic/claude-haiku-5-5","effort":"low"},
                {"provider":"agy","model":"gemini-3-pro","effort":"high"}]}]}"#,
    )
    .unwrap();

    std::fs::write(
        home.join("screen"),
        include_str!("../fixtures/screens/pi-idle.txt"),
    )
    .unwrap();

    std::fs::write(
        home.join(".swarm/adapters/fake.conf"),
        "self = if test \"$SWARM_AGENT_ID\" = seat; then printf pane-next; else printf chair; fi\n\
         spawn = if test -f \"$HOME/spawned\"; then printf pane-next; else touch \"$HOME/spawned\"; printf pane-old; fi; printf 'spawn\\n' >> \"$HOME/adapter-events\"\n\
         ring = if test -f \"$HOME/exit-on-ring\"; then SWARM_AGENT_ID=seat \"$SWARM_EXE\" exited && printf 'exited\\n' >> \"$HOME/adapter-events\"; fi; \
                if test -f \"$HOME/append-on-ring\"; then printf '{\"role\":\"user\",\"content\":\"correction\"}\\n' >> \"$HOME/worker.jsonl\"; fi\n\
         list = printf 'chair pane-old pane-next'\n\
         close = printf 'close:%s\\n' \"$SWARM_PANE\" >> \"$HOME/adapter-events\"; test ! -f \"$HOME/fail-close\"\n\
         capture = cat \"$HOME/screen\"\n\
         screen = cat \"$HOME/screen\"\n",
    )
    .unwrap();

    let cwd = std::fs::canonicalize(&home).unwrap();
    for args in [
        vec!["agent", "add", "orchestrator", "orchestrator"],
        vec![
            "launch",
            "seat",
            "review.deep",
            "--cwd",
            cwd.to_str().unwrap(),
        ],
    ] {
        let output = swarm(&home, &chair(&session), &args);
        assert!(output.status.success(), "{args:?}: {}", stderr(&output));
    }

    let connection = swarm::store::open(&home.join(".swarm/swarm.db")).unwrap();
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;

    swarm::store::set_state(
        &connection,
        &session,
        "seat",
        &swarm::agent_state::AgentState::Failed(Some(FAILURE_DETAIL.into())),
        swarm::agent_state::Source::Host,
        now,
    )
    .unwrap();
    (home, session, connection, now)
}

fn replace_failed_worker(home: &Path, session: &str, at: i64) -> Output {
    replace_at_sequence(home, session, at, "-1")
}

fn replace_at_sequence(home: &Path, session: &str, at: i64, seq: &str) -> Output {
    let cwd = std::fs::canonicalize(home).unwrap();
    let timestamp = at.to_string();
    let digest = format!("{:x}", Sha256::digest(FAILURE_DETAIL));
    let log = home.join("worker.jsonl");
    let snapshot = if log.exists() {
        format!("{:x}", Sha256::digest(std::fs::read(log).unwrap()))
    } else {
        "absent".to_owned()
    };

    let mut args = vec![
        "launch",
        "seat",
        "review.deep",
        "--replace-failed-pane",
        "pane-old",
        "--failed-at",
        &timestamp,
        "--failed-seq",
        seq,
        "--failed-detail-sha256",
        &digest,
        "--failed-log-sha256",
        &snapshot,
    ];

    args.extend([
        "--provider",
        "agy",
        "--model",
        "gemini-3-pro",
        "--effort",
        "high",
        "--cwd",
        cwd.to_str().unwrap(),
    ]);
    swarm(home, &chair(session), &args)
}

#[test]
fn a_failed_profile_worker_reuses_its_id_on_the_next_runner() {
    let (home, session, connection, at) = failed_profile_worker("replace-failed-profile");
    let log = home.join("worker.jsonl");
    std::fs::write(&log, "{}\n").unwrap();
    // Pi creates the log before the worker's first status feed records its path.
    let dir = home.join(".pi/agent/sessions/cwd");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::copy(&log, dir.join(format!("time_{session}-seat.jsonl"))).unwrap();

    let output = replace_failed_worker(&home, &session, at);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "pane-next");
    let agents = swarm::store::agents(&connection, &session).unwrap();
    let seats: Vec<_> = agents.iter().filter(|agent| agent.id == "seat").collect();
    assert_eq!(seats.len(), 1);

    let seat = seats[0];
    assert_eq!(seat.role, "review.deep");
    assert_eq!(seat.pane.as_deref(), Some("pane-next"));
    assert_eq!(seat.profile.as_deref(), Some("review.deep"));
    assert_eq!(seat.runner.as_deref(), Some("agy/gemini-3-pro/high"));
    assert_eq!(seat.model.as_deref(), Some("gemini-3-pro"));
    assert_eq!(seat.effort.as_deref(), Some("high"));
    assert_eq!(
        std::fs::read_to_string(home.join("adapter-events")).unwrap(),
        "spawn\nspawn\nclose:pane-old\n"
    );

    let script =
        std::fs::read_to_string(home.join(format!(".swarm/runs/{session}/seat.sh"))).unwrap();
    assert!(
        script.contains("'agy' '--model' 'gemini-3-pro'"),
        "{script}"
    );
}

#[test]
fn a_log_append_during_launch_preserves_the_original_worker() {
    let (home, session, connection, at) = failed_profile_worker("replace-changed-log");
    let log = home.join("worker.jsonl");
    std::fs::write(&log, "{}\n").unwrap();
    swarm::store::set_log(&connection, &session, "seat", &log).unwrap();
    std::fs::write(home.join("append-on-ring"), "").unwrap();

    let output = replace_failed_worker(&home, &session, at);

    let dir = home.join(format!(".swarm/runs/{session}"));
    assert!(!std::fs::read_dir(dir).unwrap().any(|entry| {
        let path = entry.unwrap().path();
        matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("pending" | "pi-id" | "staged")
        )
    }));

    assert!(!output.status.success(), "{}", stderr(&output));
    assert_eq!(
        swarm::store::require_pane(&connection, &session, "seat").unwrap(),
        "pane-old"
    );
    assert_eq!(
        std::fs::read_to_string(home.join("adapter-events")).unwrap(),
        "spawn\nspawn\nclose:pane-next\n"
    );
}

#[test]
fn a_finished_assignment_is_not_replayed_but_a_later_one_can_be_recovered() {
    let (home, session, connection, at) = failed_profile_worker("replace-finished");
    let message = |seq: i64, from: &str, to: &str, kind: &str| {
        connection.execute(
            "INSERT INTO message(session_id,seq,sender_id,recipient_id,kind,body_path,created_at)
             VALUES(?1,?2,?3,?4,?5,?6,?7)",
            (&session, seq, from, to, kind, format!("{seq}.txt"), at),
        ).unwrap();
    };

    message(0, "orchestrator", "seat", "ask");
    message(1, "seat", "orchestrator", "summary");
    let answered = replace_at_sequence(&home, &session, at, "0");
    assert!(!answered.status.success(), "{}", stderr(&answered));
    assert_eq!(
        swarm::store::require_pane(&connection, &session, "seat").unwrap(),
        "pane-old"
    );

    message(2, "orchestrator", "seat", "ask");
    let next = replace_at_sequence(&home, &session, at, "2");
    assert!(next.status.success(), "{}", stderr(&next));
}

#[test]
fn a_replacement_exiting_without_a_summary_notifies_the_chair() {
    let (home, session, connection, at) = failed_profile_worker("replace-exited");
    let output = replace_failed_worker(&home, &session, at);
    assert!(output.status.success(), "{}", stderr(&output));
    let seat = [
        ("SWARM_ADAPTER", "fake"),
        ("SWARM_SESSION_ID", session.as_str()),
        ("SWARM_AGENT_ID", "seat"),
    ];

    let exited = swarm(&home, &seat, &["exited"]);
    assert!(exited.status.success(), "{}", stderr(&exited));
    let inbox = swarm::store::inbox(&connection, &session, "orchestrator").unwrap();
    assert_eq!(inbox.len(), 1);
    assert_eq!(inbox[0].sender_id, "seat");
    assert_eq!(inbox[0].kind, swarm::message::Kind::Summary);
}

#[test]
fn a_message_in_the_failure_second_prevents_replacement() {
    let (home, session, connection, at) = failed_profile_worker("replace-newer-message");
    connection
        .execute(
            "INSERT INTO message(session_id,seq,sender_id,recipient_id,kind,body_path,created_at)
             VALUES(?1,0,'orchestrator','seat','ask','0.txt',?2)",
            (&session, at),
        )
        .unwrap();

    let output = replace_failed_worker(&home, &session, at);
    assert!(!output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(home.join("adapter-events")).unwrap(),
        "spawn\n"
    );
}

#[test]
fn replacement_keeps_an_unsent_draft_in_the_original_pane() {
    let (home, session, _connection, at) = failed_profile_worker("replace-draft");
    std::fs::write(home.join("screen"), "───────\nkeep this draft\n───────\n").unwrap();

    let output = replace_failed_worker(&home, &session, at);
    assert!(!output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(home.join("adapter-events")).unwrap(),
        "spawn\n"
    );
}

#[test]
fn a_staged_exit_preserves_the_original_worker() {
    let (home, session, connection, at) = failed_profile_worker("replace-early-exit");
    std::fs::write(home.join("exit-on-ring"), "").unwrap();
    let script = home.join(format!(".swarm/runs/{session}/seat.sh"));
    let before = std::fs::read(&script).unwrap();

    let output = replace_failed_worker(&home, &session, at);
    assert!(!output.status.success(), "{}", stderr(&output));
    assert_eq!(
        swarm::store::require_pane(&connection, &session, "seat").unwrap(),
        "pane-old"
    );
    assert_eq!(std::fs::read(&script).unwrap(), before);
    assert_eq!(
        std::fs::read_to_string(home.join("adapter-events")).unwrap(),
        "spawn\nspawn\nexited\nclose:pane-next\n"
    );
}

#[test]
fn a_failed_send_timestamp_keeps_the_source_route_for_cleanup() {
    let (home, old, db, _) = failed_profile_worker("handoff-sent-write");
    let marker = home.join(format!(".swarm/runs/{old}/orchestrator.profile.json"));
    let route = r#"{"pane":"chair","runner":"claude/opus/high","cwd":"/"}"#;
    std::fs::write(&marker, route).unwrap();
    let new = swarm::store::create_session(
        &db,
        swarm::message::TalkMode::Lane,
        &home,
        Some(("pi", "synthetic")),
        Some("fake"),
    )
    .unwrap();
    swarm::store::add_agent(&db, &new, "orchestrator", "orchestrator").unwrap();
    swarm::store::set_pane(&db, &new, "orchestrator", "pane-next").unwrap();

    let deliver = || {
        swarm_input(
            &home,
            &chair(&new),
            &[
                "type",
                "orchestrator",
                "--handoff-pane",
                "pane-next",
                "--handoff-source",
                &old,
            ],
            Some("continue"),
        )
    };

    db.execute_batch(
        "CREATE TRIGGER refuse_sent BEFORE UPDATE OF sent_at ON agent
         BEGIN SELECT RAISE(ABORT, 'sent-write-refused'); END;",
    )
    .unwrap();
    let refused = deliver();
    assert!(!refused.status.success());
    assert!(
        stderr(&refused).contains("sent-write-refused"),
        "{}",
        stderr(&refused)
    );
    assert_eq!(std::fs::read_to_string(&marker).unwrap(), route);

    db.execute_batch("DROP TRIGGER refuse_sent").unwrap();
    let sent = deliver();
    assert!(sent.status.success(), "{}", stderr(&sent));
    assert!(!marker.exists());
}

#[test]
fn a_close_error_stops_the_automatic_handoff() {
    let (home, session, _connection, at) = failed_profile_worker("replace-close-error");
    std::fs::write(home.join("fail-close"), "").unwrap();

    let output = replace_failed_worker(&home, &session, at);
    assert!(!output.status.success(), "{}", stderr(&output));
    assert!(output.stdout.is_empty());
    assert_eq!(
        std::fs::read_to_string(home.join("adapter-events")).unwrap(),
        "spawn\nspawn\nclose:pane-old\n"
    );

    let old = swarm(
        &home,
        &[
            ("SWARM_ADAPTER", "fake"),
            ("SWARM_SESSION_ID", &session),
            ("SWARM_AGENT_ID", "seat"),
            ("SWARM_PTY_PANE", "pane-old"),
        ],
        &["inbox"],
    );
    assert!(!old.status.success(), "the old pane still owns the inbox");
}

#[test]
fn replacing_a_stale_failed_pane_leaves_the_current_worker_untouched() {
    let (home, session, connection, at) = failed_profile_worker("replace-stale-profile");
    let script = home.join(format!(".swarm/runs/{session}/seat.sh"));
    let before = std::fs::read(&script).unwrap();
    // A newer launch has already taken the worker's row since the app read pane-old.
    swarm::store::set_pane(&connection, &session, "seat", "pane-next").unwrap();

    let output = replace_failed_worker(&home, &session, at);
    assert!(!output.status.success(), "{}", stderr(&output));
    let agents = swarm::store::agents(&connection, &session).unwrap();
    let seat = agents.iter().find(|agent| agent.id == "seat").unwrap();
    assert_eq!(seat.pane.as_deref(), Some("pane-next"));
    assert_eq!(
        seat.runner.as_deref(),
        Some("pi/anthropic/claude-haiku-5-5/low")
    );
    assert_eq!(std::fs::read(&script).unwrap(), before);
    assert_eq!(
        std::fs::read_to_string(home.join("adapter-events")).unwrap(),
        "spawn\n"
    );
}
