//! Tests for server action execute.

use super::*;
use crate::serve::test_support::*;

fn send_exit_fixture(code: i32) -> Fixture {
    let fixture = action_fixture();
    let session = &fixture.session;
    let cli = format!(
        r#"#!/bin/sh
case "$1" in
  session) echo '{session}' ;;
  launch) echo fixture-pane ;;
  type|answer) read -r prompt; echo 'Dispatch unconfirmed' >&2; exit {code} ;;
esac
"#
    );
    std::fs::write(&fixture.app.cli, cli).unwrap();
    fixture
}

#[tokio::test]
async fn send_unconfirmed_depends_on_the_exit_code_not_the_message() {
    let failed = json!({"error": "Dispatch unconfirmed"});
    let unconfirmed = json!({"error": "Dispatch unconfirmed", "sendUnconfirmed": true});
    for (code, expected) in [(1, failed), (3, unconfirmed)] {
        let fixture = send_exit_fixture(code);
        let body = json!({"session": fixture.session, "agent": "chair", "text": "Fix it"});
        let result = call_action(&fixture, "/api/chat/send", body).await;
        let err = result.unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
        assert_eq!(err.body.0, expected);
    }
}

#[tokio::test]
async fn a_typed_answer_preserves_an_unconfirmed_dispatch() {
    let fixture = send_exit_fixture(3);
    let body = json!({
        "session": fixture.session, "agent": "chair", "prompt_id": "question", "text": "yes"
    });
    let err = call_action(&fixture, "/api/chat/answer", body)
        .await
        .unwrap_err();
    assert_eq!(err.status, StatusCode::CONFLICT);
    assert!(err.send_unconfirmed());
}

#[tokio::test]
async fn old_clients_cannot_dispatch_work_they_might_replay() {
    let fixture = action_fixture();
    let send = json!({"session": fixture.session, "agent": "chair", "text": "Fix it"});
    let start = json!({"cwd": env!("CARGO_MANIFEST_DIR"), "prompt": "Fix it"});
    let issue = json!({"cwd": "/repo", "place": {"kind": "issue", "number": 1}});

    for (route, body) in [
        ("/api/chat/send", send),
        ("/api/chat/new", start),
        ("/api/chat/new", issue),
    ] {
        for header in [None, Some("0")] {
            let err = post_with_capability(&fixture.app, route, body.clone(), header)
                .await
                .unwrap_err();
            assert_eq!(err.status, StatusCode::PRECONDITION_REQUIRED);
        }
    }
    assert!(action_calls(&fixture).is_empty());
}

#[tokio::test]
async fn send_unconfirmed_keeps_the_new_chat_without_a_failed_send() {
    let fixture = send_exit_fixture(3);
    let hub = &fixture.app.hub;
    let watch = client(&[]);
    hub.lock().unwrap().streams.insert("watch".into(), watch);
    let body = json!({"cwd": env!("CARGO_MANIFEST_DIR"), "prompt": "Fix it"});
    let done = start_chat(&fixture, body).await.unwrap();
    assert_eq!(done["session"], fixture.session);
    assert_eq!(done["sendUnconfirmed"], true);
    assert!(done.get("sendError").is_none());
    for frame in &hub.lock().unwrap().streams["watch"].queue {
        let data: Value = serde_json::from_str(&frame.data).unwrap();
        if frame.name == "chat-start" && data["step"] == "send" {
            assert_ne!(data["state"], "failed");
        }
    }
}

#[tokio::test]
async fn sends_reject_replaced_chairs_but_only_flow_requires_an_unarchived_chat() {
    let fixture = action_fixture();
    let mut db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    let successor = new_linked_test_session(&db, &fixture.session, None);
    let route = "/api/chat/send";
    let ordinary = json!({"session": fixture.session, "agent": "chair", "text": "hello"});
    let mut followup = ordinary.clone();
    followup["flow_followup"] = json!(true);

    let stale = call_action(&fixture, route, ordinary.clone())
        .await
        .unwrap_err();
    assert_eq!(stale.status, StatusCode::CONFLICT);
    let send = || call_action(&fixture, route, followup.clone());
    assert_eq!(send().await.unwrap_err().status, StatusCode::CONFLICT);
    swarm::store::set_sessions_archived(&mut db, &[successor, fixture.session.clone()], true)
        .unwrap();
    assert_eq!(send().await.unwrap_err().status, StatusCode::CONFLICT);
    assert_eq!(action_calls(&fixture), "");

    let _ = call_action(&fixture, route, ordinary).await.unwrap();
    swarm::store::set_sessions_archived(&mut db, std::slice::from_ref(&fixture.session), false)
        .unwrap();
    let _ = send().await.unwrap();
    assert_eq!(
        action_calls(&fixture).matches("type orchestrator").count(),
        2
    );
}

#[tokio::test]
async fn flow_rejects_missing_folders_and_read_only_workspaces_before_acting() {
    let fixture = action_fixture();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    let archived = fixture.chat_in_archived_workspace();
    swarm::store::add_agent(&db, &archived, "orchestrator", "chat").unwrap();
    db.execute(
        "UPDATE session SET cwd = ?1 WHERE id = ?2",
        (fixture.dir.join("gone").to_str().unwrap(), &fixture.session),
    )
    .unwrap();

    for session in [&fixture.session, &archived] {
        let send =
            json!({"session": session, "agent": "chair", "text": "review", "flow_followup": true});
        let error = call_action(&fixture, "/api/chat/send", send)
            .await
            .unwrap_err();
        assert_eq!(error.status, StatusCode::CONFLICT);
    }

    let resume = json!({"session": archived, "flow_archived": false});
    let error = call_action(&fixture, "/api/chat/resume", resume)
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::CONFLICT);
    assert!(action_calls(&fixture).is_empty());
}

#[tokio::test]
async fn queued_flow_send_expires_before_typing() {
    let fixture = action_fixture();
    let mut send: SendAction = decode(json!({
        "session": fixture.session, "agent": "chair", "text": "review", "flow_followup": true,
    }))
    .unwrap();
    send.received -= Duration::from_secs(35);

    let error = enqueue_action(&fixture.app, Action::Send(send))
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::GATEWAY_TIMEOUT);
    assert!(action_calls(&fixture).is_empty());
}

#[tokio::test]
async fn flow_rejects_a_link_into_an_archived_workspace() {
    let dir = std::env::temp_dir().join(format!("flow-link-{}", uuid::Uuid::now_v7()));
    let fixture = action_fixture_at(Fixture::at(dir));
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    fixture.chat_in_archived_workspace();
    let link = fixture.dir.join("review");
    std::os::unix::fs::symlink(Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &link).unwrap();
    db.execute(
        "UPDATE session SET cwd = ?1 WHERE id = ?2",
        (link.to_str().unwrap(), &fixture.session),
    )
    .unwrap();

    let send = json!({
        "session": fixture.session, "agent": "chair", "text": "review", "flow_followup": true,
    });
    let error = call_action(&fixture, "/api/chat/send", send)
        .await
        .unwrap_err();
    assert_eq!(error.status, StatusCode::CONFLICT);
    assert!(action_calls(&fixture).is_empty());
}

#[tokio::test]
async fn send_cleans_claude_only_and_refuses_empty_cleaned_text() {
    let fixture = action_fixture();
    let text = "soft\u{ad}hyphen a\u{200c}b c\u{200b}d e\u{85}f 🏴\u{e0067}\u{e007f}";
    for provider in ["claude", "codex", "agy"] {
        let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
        connection
            .execute(
                "UPDATE session SET chair_provider = ?1 WHERE id = ?2",
                (provider, &fixture.session),
            )
            .unwrap();
        let _ = call_action(
            &fixture,
            "/api/chat/send",
            json!({"session":fixture.session,"agent":"chair","text":text}),
        )
        .await
        .unwrap();
        let actual =
            std::fs::read_to_string(fixture.app.root.parent().unwrap().join("text")).unwrap();
        assert_eq!(
            actual,
            if provider == "claude" {
                claude_text::cleaned(text)
            } else {
                text.into()
            }
        );
    }
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    connection
        .execute(
            "UPDATE session SET chair_provider = 'claude' WHERE id = ?1",
            [&fixture.session],
        )
        .unwrap();
    let before = action_calls(&fixture);
    assert_eq!(
        call_action(
            &fixture,
            "/api/chat/send",
            json!({"session":fixture.session,"agent":"chair","text":"\u{200b}"})
        )
        .await
        .unwrap_err()
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(action_calls(&fixture), before);
    // A child provider has its own rule, independent of the chair.
    connection
        .execute(
            "UPDATE agent SET provider = 'codex' WHERE session_id = ?1 AND id = 'worker'",
            [&fixture.session],
        )
        .unwrap();
    let _ = call_action(
        &fixture,
        "/api/chat/send",
        json!({"session":fixture.session,"agent":"worker","text":text}),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(fixture.app.root.parent().unwrap().join("text")).unwrap(),
        text
    );
}
#[tokio::test]
async fn send_with_unknown_provider_preserves_text() {
    let fixture = action_fixture();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    connection
        .execute(
            "UPDATE session SET chair_provider = NULL WHERE id = ?1",
            [&fixture.session],
        )
        .unwrap();
    let text = "a\u{200b}b";
    let _ = call_action(
        &fixture,
        "/api/chat/send",
        json!({"session":fixture.session,"agent":"chair","text":text}),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(fixture.app.root.parent().unwrap().join("text")).unwrap(),
        text
    );
}

#[test]
fn archived_results_keep_the_title_from_the_tree_owner() {
    let mut owner = choices::OwnerChoices::default();
    owner.chat_names.insert("old".into(), "Saved title".into());
    let snapshot = json!({
        "sessions": [],
        "archived": [{"id":"old","cwd":"/repo","workspace":"/repo","title":"Automatic title","archivedAt":42}]
    });
    let titles = tree::archived_titles(&snapshot, &owner);
    assert_eq!(titles.get("old").map(String::as_str), Some("Saved title"));
    assert!(!titles.contains_key("missing"));
}
