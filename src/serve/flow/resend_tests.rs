use super::tests::{FLOW_SCHEMA, serve_once};
use crate::serve::test_support::{Fixture, post_route};
use crate::serve::*;
use rusqlite::Connection;
use std::io::{Read, Write};

#[test]
fn request_bridge_resend_pr_sends_bearer_token_and_parses_conflict() {
    let (tx, rx) = std::sync::mpsc::channel();
    let (port, server) = serve_once(move |stream| {
        let mut req = [0u8; 1024];
        let n = stream.read(&mut req).unwrap();
        let text = String::from_utf8_lossy(&req[..n]).into_owned();
        let ok = text.contains("POST /resend-pr HTTP/1.1")
            && text.contains("Authorization: Bearer secret-tok")
            && text.contains("\"pr_number\":2605")
            && text.contains("\"item_key\":\"github_pr:2605\"");
        tx.send(ok).unwrap();

        let body = "{\"error\":\"PR #2605 is merged, not open.\"}";
        let reply = format!(
            "HTTP/1.1 409 Conflict\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).unwrap();
    });

    let err = super::setup::request_bridge_resend_pr(
        "127.0.0.1",
        port,
        "secret-tok",
        2605,
        "github_pr:2605",
        None,
    )
    .expect_err("expected 409 conflict");
    assert!(
        matches!(err, super::setup::BridgeResendError::Conflict(msg) if msg.contains("merged"))
    );
    assert!(rx.recv().unwrap());
    server.join().unwrap();
}

#[tokio::test]
async fn flow_resend_route_requeues_exits_and_failed_chats_while_guarding_holds() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let db_path = dir.join("state.sqlite");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    let payload = r#"{"prompt_template":"pr-review.md","role":"chat","head_oid":"abc123"}"#;
    conn.execute_batch(&format!(
        "INSERT INTO threads(item_key, source, status, created_unix_secs, github_pr_number,
                             github_head_oid, swarm_session_id, chat_title) VALUES
            ('github_pr:42', 'github_pr', 'start_failed', 100, 42, 'abc123', '', 'Review PR #42'),
            ('github_pr:43', 'github_pr', 'start_failed', 105, 43, 'def456', '', 'Pre-archive PR #43'),
            ('slack_monitor:C1:1.0', 'slack_monitor', 'delivery_failed', 110, NULL, NULL, 'sess-m', 'Alert'),
            ('linear:ENG-2', 'linear', 'send_unconfirmed', 115, NULL, NULL, 'sess-u', 'ENG-2');

         INSERT INTO events VALUES
            ('github_pr:42:abc123', 'github_pr:42', 'github_pr', 100, 'rule_spawned'),
            ('github_pr:43:def456', 'github_pr:43', 'github_pr', 105, 'rule_spawned'),
            ('linear:ENG-1:ev', NULL, 'linear', 120, 'queued'),
            ('start_confirmation:st-1', 'linear:ENG-2', 'linear', 125, 'dismissed');

         INSERT INTO dispatch_queue VALUES
            ('linear:ENG-1', 'linear:ENG-1:ev', 'linear', 'ENG-1: retry', 'queued', '{payload}', 120, 120, 120);

         INSERT INTO dispatch_archive VALUES
            ('github_pr:42:abc123', 'github_pr:42', 'github_pr', 'Review PR #42', '{payload}', 100);"
    ))
    .unwrap();
    drop(conn);

    // 1. Snapshot exposes can_resend on failed chats (both archived and pre-archive GitHub PR),
    //    and keeps delivery_failed / send_unconfirmed / start_confirmation protected.
    let initial = super::read(State(fixture.app.clone())).await.unwrap().0;
    let items = initial["items"].as_array().unwrap();
    let item_resend = |key: &str| {
        items.iter().find(|i| i["item_key"] == key).unwrap()["can_resend"]
            .as_bool()
            .unwrap()
    };
    assert!(item_resend("github_pr:42"));
    assert!(item_resend("github_pr:43"));
    assert!(!item_resend("slack_monitor:C1:1.0"));
    assert!(!item_resend("linear:ENG-2"));

    // 2. Dismissing a queued event preserves its payload in dispatch_archive so Resend works.
    let dismissed = post_route(
        &fixture.app,
        "/api/flow/events/dismiss",
        json!({ "event_key": "linear:ENG-1:ev" }),
    )
    .await
    .unwrap()
    .0;

    let dismissed_ev = dismissed["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event_key"] == "linear:ENG-1:ev")
        .unwrap();
    assert_eq!(dismissed_ev["can_resend"], true);
    assert_eq!(dismissed_ev["title"], "ENG-1: retry");

    let resent_exit = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "event_key": "linear:ENG-1:ev" }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(resent_exit["pending_total"], 1);
    assert_eq!(
        resent_exit["pending_events"][0]["event_key"],
        "linear:ENG-1:ev"
    );
    assert_eq!(resent_exit["pending_events"][0]["status"], "queued");

    // 3. Resending an archived failed chat clears github_head_oid and queues immediately.
    let resent_chat = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "item_key": "github_pr:42" }),
    )
    .await
    .unwrap()
    .0;

    assert_eq!(resent_chat["pending_total"], 2);
    let pr42 = resent_chat["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["item_key"] == "github_pr:42")
        .unwrap();
    assert_eq!(pr42["can_resend"], false);

    // Repeating resend while already queued is idempotent.
    let repeated = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "item_key": "github_pr:42" }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(repeated["pending_total"], 2);

    // 4. Confirmed dismissal of an uncertain hold purges dispatch_archive so it cannot replay.
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(&format!(
        "INSERT INTO events VALUES ('linear:ENG-7:u', NULL, 'linear', 130, 'queued');
         INSERT INTO dispatch_queue VALUES
            ('linear:ENG-7', 'linear:ENG-7:u', 'linear', 'ENG-7', 'uncertain', '{payload}', 130, 130, 130);
         INSERT INTO dispatch_archive VALUES
            ('linear:ENG-7:u', 'linear:ENG-7', 'linear', 'ENG-7', '{payload}', 130);

         INSERT INTO threads(item_key, source, status, created_unix_secs, github_pr_number,
                             github_head_oid, swarm_session_id, chat_title) VALUES
            ('github_pr:50', 'github_pr', 'open', 140, 50, 'newhead12345', 'sess-50', 'PR #50');
         INSERT INTO events VALUES ('github_pr:50:oldhead12345', NULL, 'github_pr', 135, 'dismissed');
         INSERT INTO dispatch_archive VALUES
            ('github_pr:50:oldhead12345', 'github_pr:50', 'github_pr', 'PR #50', '{payload}', 135);"
    ))
    .unwrap();
    drop(conn);

    let after_uncertain = post_route(
        &fixture.app,
        "/api/flow/events/dismiss",
        json!({ "event_key": "linear:ENG-7:u", "confirm_uncertain": true }),
    )
    .await
    .unwrap()
    .0;
    let uncertain_ev = after_uncertain["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event_key"] == "linear:ENG-7:u")
        .unwrap();
    assert_eq!(uncertain_ev["can_resend"], false);

    // Older PR exit cannot replay while the PR chat is open.
    let stale_pr_ev = after_uncertain["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event_key"] == "github_pr:50:oldhead12345")
        .unwrap();
    assert_eq!(stale_pr_ev["can_resend"], false);

    // 5. Guards: unconfirmed/delivery_failed chats, purged uncertain holds, and stale PR exits are rejected.
    for body in [
        json!({ "item_key": "slack_monitor:C1:1.0" }),
        json!({ "item_key": "linear:ENG-2" }),
        json!({ "event_key": "start_confirmation:st-1" }),
        json!({ "event_key": "linear:ENG-7:u" }),
        json!({ "event_key": "github_pr:50:oldhead12345" }),
    ] {
        let err = post_route(&fixture.app, "/api/flow/events/resend", body)
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
    }

    for bad in [
        json!({}),
        json!({ "event_key": "a", "item_key": "b" }),
        json!({ "event_key": "   " }),
    ] {
        let err = post_route(&fixture.app, "/api/flow/events/resend", bad)
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::BAD_REQUEST);
    }

    let missing = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "item_key": "github_pr:9999" }),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    // 5. Verify github_head_oid was cleared and foreign keys remain intact.
    let conn = Connection::open(&db_path).unwrap();
    let head_oid: Option<String> = conn
        .query_row(
            "SELECT github_head_oid FROM threads WHERE item_key = 'github_pr:42'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(head_oid.is_none());

    let fk_violations: Vec<String> = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(fk_violations.is_empty(), "FK violations: {fk_violations:?}");
}
