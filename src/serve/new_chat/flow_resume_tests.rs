//! Tests for Flow's guarded resume and send of a chat's chair.

use super::*;
use crate::serve::test_support::*;

#[tokio::test]
async fn flow_resume_keeps_the_archive_on_failure_and_reuses_a_live_chair() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    db.execute("UPDATE session SET archived_at = 42", [])
        .unwrap();
    let archive_time = || {
        db.query_row("SELECT archived_at FROM session", [], |row| {
            row.get::<_, Option<i64>>(0)
        })
        .unwrap()
    };

    let resume = |archived: bool| {
        call_action(
            &fixture,
            "/api/chat/resume",
            json!({"session": fixture.session, "flow_archived": archived}),
        )
    };

    assert_eq!(
        resume(false).await.unwrap_err().status,
        StatusCode::CONFLICT
    );
    assert_eq!(archive_time(), Some(42));

    std::fs::write(&fixture.app.cli, "#!/bin/sh\necho \"$*\" >&2\nexit 1\n").unwrap();
    let automated = "launch orchestrator chat --resume --automated";
    assert_eq!(resume(true).await.unwrap_err().text(), automated);
    assert_eq!(archive_time(), Some(42));

    // A stopped host may have left its old pane id. Only a live pane avoids launch.
    let adapter = fixture.app.root.join("adapters/tmux-swarm.conf");
    swarm::store::set_pane(&db, &fixture.session, "orchestrator", "%1").unwrap();
    std::fs::write(&adapter, "list = true\n").unwrap();
    assert_eq!(resume(true).await.unwrap_err().text(), automated);
    assert_eq!(archive_time(), Some(42));

    let listed = |line: &str, screen: &str| {
        let config = format!("list = echo \"{line}\"\nscreen = printf '{screen}'\n");
        std::fs::write(&adapter, config).unwrap();
    };
    let chair = "session=swarm_${SWARM_SESSION_ID}_orchestrator";
    let composer = r"────\n❯\n────\n";
    listed("%1 swarm session=swarm_other_worker", composer);
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(42));

    // Even the right terminal can be a shell left by a failed launch, with stale output.
    listed(&format!("%1 zsh {chair}"), composer);
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(42));

    listed(&format!("%1 swarm {chair}"), "$ ");
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(42));

    db.execute("UPDATE session SET chair_provider = 'agy'", [])
        .unwrap();
    listed(&format!("%1 agy {chair}"), r"────\n> unsent note\n────\n");
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(42));
    db.execute("UPDATE session SET chair_provider = 'claude'", [])
        .unwrap();

    let hosted = format!("pty:{}:1", fixture.session);
    swarm::store::set_pane(&db, &fixture.session, "orchestrator", &hosted).unwrap();
    listed(&format!("{hosted} - activity=0"), composer);
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(42));

    swarm::store::set_pane(&db, &fixture.session, "orchestrator", "%1").unwrap();
    listed(&format!("%1 swarm {chair}"), composer);
    for archived in [true, false] {
        let response = resume(archived).await.unwrap();
        assert_eq!(response["pane"], "%1");
        assert_eq!(response["resumed"], false);
        assert_eq!(archive_time(), None);
    }
    assert_eq!(resume(true).await.unwrap_err().status, StatusCode::CONFLICT);

    swarm::store::set_pane(&db, &fixture.session, "orchestrator", &hosted).unwrap();
    listed(&format!("{hosted} - activity=0 chair=pty"), composer);
    assert_eq!(resume(false).await.unwrap()["pane"], hosted);
}

#[tokio::test]
async fn flow_send_checks_the_chair_again_before_typing() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    swarm::store::set_pane(&db, &fixture.session, "orchestrator", "%1").unwrap();
    let cli = swarm::adapter::shell_line(&[real_cli().to_string_lossy().into_owned()]);
    std::fs::write(&fixture.app.cli, format!("#!/bin/sh\nexec {cli} \"$@\"\n")).unwrap();
    let delivered = fixture.app.root.parent().unwrap().join("delivered");
    let send = || {
        call_action(
            &fixture,
            "/api/chat/send",
            json!({"session":fixture.session,"agent":"chair","text":"review","flow_followup":true}),
        )
    };

    let pane = |command: &str, agent: &str, before_screen: &str| {
        let config = format!(
            r#"list = echo "%1 {command} session=swarm_${{SWARM_SESSION_ID}}_{agent}"
capture = printf '────\n❯\n────\n'
screen = {before_screen}printf '────\n❯\n────\n'
ring = printf '%s' "$SWARM_TEXT" >> "$SWARM_HOME/delivered"
"#
        );
        std::fs::write(fixture.app.root.join("adapters/tmux-swarm.conf"), config).unwrap();
    };
    for (command, agent) in [("swarm", "worker"), ("zsh", "orchestrator")] {
        pane(command, agent, "");
        assert_eq!(send().await.unwrap_err().status, StatusCode::CONFLICT);
        assert!(!delivered.exists());
    }

    // The CLI keeps its working directory when the saved folder moves during readiness.
    let cwd = fixture.dir.join("home/chat");
    std::fs::create_dir(&cwd).unwrap();
    db.execute("UPDATE session SET cwd = ?1", [cwd.to_str().unwrap()])
        .unwrap();
    pane(
        "swarm",
        "orchestrator",
        r#"mv "$SWARM_HOME/chat" "$SWARM_HOME/moved" && "#,
    );
    assert_eq!(send().await.unwrap_err().status, StatusCode::CONFLICT);
    assert!(!delivered.exists());
    std::fs::rename(fixture.dir.join("home/moved"), &cwd).unwrap();

    pane("swarm", "orchestrator", "");
    let _ = send().await.unwrap();
    assert_eq!(std::fs::read_to_string(delivered).unwrap(), "review");
}

#[tokio::test]
async fn flow_resume_does_not_undo_an_unarchive_during_launch() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    let cli = swarm::adapter::shell_line(&[real_cli().to_string_lossy().into_owned()]);
    let resume = || {
        call_action(
            &fixture,
            "/api/chat/resume",
            json!({"session": fixture.session, "flow_archived": true}),
        )
    };

    // Unarchive by owner during a failed launch, or by launch itself after a successful spawn.
    for success in [false, true] {
        db.execute("UPDATE session SET archived_at = 42", [])
            .unwrap();
        let result = if success {
            "echo fixture-pane"
        } else {
            "echo refused >&2; exit 1"
        };
        let launch =
            format!("#!/bin/sh -e\n{cli} session unarchive \"$SWARM_SESSION_ID\"\n{result}\n");
        std::fs::write(&fixture.app.cli, launch).unwrap();

        if success {
            let response = resume().await.unwrap();
            assert_eq!(response["pane"], "fixture-pane");
            assert_eq!(response["resumed"], true);
        } else {
            assert_eq!(resume().await.unwrap_err().text(), "refused");
        }

        let state = swarm::store::continuation_source_state(&db, &fixture.session).unwrap();
        assert_eq!(state, (false, false));
        assert_eq!(resume().await.unwrap_err().status, StatusCode::CONFLICT);
    }
}

#[tokio::test]
async fn flow_resume_does_not_reuse_a_hosted_chair_whose_host_is_ending() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    let hosted = format!("pty:{}:1", fixture.session);
    swarm::store::set_pane(&db, &fixture.session, "orchestrator", &hosted).unwrap();
    let host_lists = |row: &str| {
        let config =
            format!("list = echo \"{hosted} {row}\"\nscreen = printf '────\\n❯\\n────\\n'\n");
        std::fs::write(fixture.app.root.join("adapters/tmux-swarm.conf"), config).unwrap();
    };
    let archive = |age: i64| {
        let at = swarm::now() as i64 - age;
        db.execute("UPDATE session SET archived_at = ?1", [at])
            .unwrap();
        at
    };
    let archive_time = || {
        db.query_row("SELECT archived_at FROM session", [], |row| {
            row.get::<_, Option<i64>>(0)
        })
        .unwrap()
    };
    let resume = || {
        call_action(
            &fixture,
            "/api/chat/resume",
            json!({"session": fixture.session, "flow_archived": true}),
        )
    };

    // Its headless host ends a chat archived over an hour ago, so the chair may be hanging up.
    host_lists("- activity=0 ends-stale chair=pty");
    let at = archive(2 * 60 * 60);
    assert_eq!(resume().await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(archive_time(), Some(at));
    assert!(action_calls(&fixture).is_empty());

    // A recently archived chair is reused.
    archive(60);
    assert_eq!(resume().await.unwrap()["pane"], hosted);
    assert_eq!(archive_time(), None);

    // A host from an older binary never ends the chair, so waiting would not help.
    host_lists("- activity=0 chair=pty");
    archive(2 * 60 * 60);
    assert_eq!(resume().await.unwrap()["pane"], hosted);
    assert_eq!(archive_time(), None);
}

#[tokio::test]
async fn flow_resume_checks_the_saved_target_before_launch() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    let resume = |session: &str| {
        call_action(
            &fixture,
            "/api/chat/resume",
            json!({"session": session, "flow_archived": false}),
        )
    };

    let no_identity = new_test_session(&db, None);
    let superseded = new_test_session(&db, Some(("claude", "old")));
    new_linked_test_session(&db, &superseded, None);
    let imported = |cwd: &Path, adapter| {
        swarm::store::create_session(
            &db,
            swarm::message::TalkMode::Lane,
            cwd,
            Some(("claude", "saved")),
            adapter,
        )
        .unwrap()
    };

    let missing = imported(&fixture.dir.join("gone"), None);
    let incompatible = imported(&fixture.dir, Some("tmux"));
    for id in [no_identity, superseded, missing, incompatible] {
        assert_eq!(resume(&id).await.unwrap_err().status, StatusCode::CONFLICT);
    }
    assert!(action_calls(&fixture).is_empty());
    let valid = imported(&fixture.dir, None);
    assert_eq!(resume(&valid).await.unwrap()["pane"], "fixture-pane");
}
