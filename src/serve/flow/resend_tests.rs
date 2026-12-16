use super::tests::{FLOW_SCHEMA, serve_once};
use crate::serve::test_support::{Fixture, post_route};
use crate::serve::*;
use rusqlite::Connection;
use std::io::{Read, Write};

fn find_row<'a>(snapshot: &'a Value, list: &str, key: &str, id: &str) -> &'a Value {
    snapshot[list]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row[key] == id)
        .unwrap_or_else(|| panic!("missing {list} row where {key}={id}"))
}

#[test]
fn request_bridge_resend_pr_sends_bearer_token_and_parses_errors() {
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

    // Old bridge without /resend-pr returns 404 "not found" -> actionable Setup update error.
    let (stale_port, stale_server) = serve_once(move |stream| {
        let mut req = [0u8; 1024];
        let _ = stream.read(&mut req);
        let body = "{\"error\":\"not found\"}";
        let reply = format!(
            "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        stream.write_all(reply.as_bytes()).unwrap();
    });

    let stale_err = super::setup::request_bridge_resend_pr(
        "127.0.0.1",
        stale_port,
        "secret-tok",
        2605,
        "github_pr:2605",
        None,
    )
    .expect_err("expected stale bridge unavailable");
    assert!(
        matches!(stale_err, super::setup::BridgeResendError::Unavailable(msg) if msg.contains("Setup"))
    );
    stale_server.join().unwrap();

    let non_loopback = super::setup::request_bridge_resend_pr(
        "0.0.0.0",
        39015,
        "secret-tok",
        2605,
        "github_pr:2605",
        None,
    )
    .expect_err("expected non-loopback rejection");
    assert!(
        matches!(non_loopback, super::setup::BridgeResendError::Failed(msg) if msg.contains("loopback"))
    );
}

#[tokio::test]
async fn flow_resend_route_requeues_exits_and_failed_chats_while_guarding_holds() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let db_path = dir.join("state.sqlite");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    let ws_hash = super::resend_policy::workspace_id("/ws/a", "acme/a");
    let payload = r#"{"prompt_template":"linear.md","role":"build","project_cwd":"/ws/a","repository":"acme/a"}"#;
    conn.execute_batch(&format!(
        "INSERT INTO meta VALUES ('verified_workspace', '{ws_hash}');

         INSERT INTO threads(item_key, source, status, created_unix_secs, github_pr_number,
                             github_head_oid, swarm_session_id, chat_title) VALUES
            ('linear:ENG-3', 'linear', 'start_failed', 100, NULL, NULL, 'old-sess', 'ENG-3: fix'),
            ('github_pr:43', 'github_pr', 'start_failed', 105, 43, 'def456', '', 'Pre-archive PR #43'),
            ('slack_monitor:C1:1.0', 'slack_monitor', 'delivery_failed', 110, NULL, NULL, 'sess-m', 'Alert'),
            ('linear:ENG-2', 'linear', 'send_unconfirmed', 115, NULL, NULL, 'sess-u', 'ENG-2');

         INSERT INTO events VALUES
            ('linear:ENG-3:ev', 'linear:ENG-3', 'linear', 100, 'rule_spawned'),
            ('github_pr:43:def456', 'github_pr:43', 'github_pr', 105, 'rule_spawned'),
            ('linear:ENG-1:ev', NULL, 'linear', 120, 'queued'),
            ('start_confirmation:st-1', 'linear:ENG-2', 'linear', 125, 'dismissed');

         INSERT INTO dispatch_queue VALUES
            ('linear:ENG-1', 'linear:ENG-1:ev', 'linear', 'ENG-1: retry', 'queued', '{payload}', 120, 120, 120);

         INSERT INTO dispatch_archive VALUES
            ('linear:ENG-3:ev', 'linear:ENG-3', 'linear', 'ENG-3: fix', '{payload}', 100),
            ('start_confirmation:st-1', 'linear:ENG-2', 'linear', 'Hold', '{payload}', 125);"
    ))
    .unwrap();
    drop(conn);

    // 0. Unconfigured Flow fails closed: snapshot hides Resend and resend route returns 503.
    let unconfigured = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(
        find_row(&unconfigured, "items", "item_key", "linear:ENG-3")["can_resend"],
        false
    );
    assert_eq!(
        find_row(&unconfigured, "items", "item_key", "github_pr:43")["can_resend"],
        false
    );

    let uncfg_err = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "item_key": "linear:ENG-3" }),
    )
    .await
    .unwrap_err();
    assert_eq!(uncfg_err.status, StatusCode::SERVICE_UNAVAILABLE);

    std::fs::write(
        dir.join("config.json"),
        r#"{"swarm":{"project_cwd":"/ws/a"},"github":{"repo":"acme/a"}}"#,
    )
    .unwrap();

    // 1. Configured snapshot exposes can_resend on matching failed chats,
    //    and keeps delivery_failed / send_unconfirmed / start_confirmation protected.
    let initial = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(
        find_row(&initial, "items", "item_key", "linear:ENG-3")["can_resend"],
        true
    );
    assert_eq!(
        find_row(&initial, "items", "item_key", "github_pr:43")["can_resend"],
        true
    );

    assert_eq!(
        find_row(&initial, "items", "item_key", "slack_monitor:C1:1.0")["can_resend"],
        false
    );
    assert_eq!(
        find_row(&initial, "items", "item_key", "linear:ENG-2")["can_resend"],
        false
    );
    assert_eq!(
        find_row(&initial, "events", "event_key", "start_confirmation:st-1")["can_resend"],
        false
    );

    // 2. Dismissing a queued event preserves its payload in dispatch_archive so Resend works.
    let dismissed = post_route(
        &fixture.app,
        "/api/flow/events/dismiss",
        json!({ "event_key": "linear:ENG-1:ev" }),
    )
    .await
    .unwrap()
    .0;

    let dismissed_ev = find_row(&dismissed, "events", "event_key", "linear:ENG-1:ev");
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

    // 3. Resending an archived failed chat clears swarm_session_id and queues immediately;
    //    GitHub PR resend routes through the bridge (503 when bridge pump-token is absent).
    let resent_chat = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "item_key": "linear:ENG-3" }),
    )
    .await
    .unwrap()
    .0;

    assert_eq!(resent_chat["pending_total"], 2);
    assert_eq!(
        find_row(&resent_chat, "items", "item_key", "linear:ENG-3")["can_resend"],
        false
    );

    let repeated = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "item_key": "linear:ENG-3" }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(repeated["pending_total"], 2);

    let pr_no_bridge = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "item_key": "github_pr:43" }),
    )
    .await
    .unwrap_err();
    assert_eq!(pr_no_bridge.status, StatusCode::SERVICE_UNAVAILABLE);

    // 4. Confirmed dismissal of uncertain holds writes a tombstone that blocks event AND item resend.
    let conn = Connection::open(&db_path).unwrap();

    conn.execute_batch(&format!(
        "INSERT INTO threads(item_key, source, status, created_unix_secs, swarm_session_id, chat_title) VALUES
            ('linear:ENG-7', 'linear', 'ended_empty', 120, 'sess-7', 'ENG-7');
         INSERT INTO events VALUES
            ('linear:ENG-1:ev2', NULL, 'linear', 119, 'dismissed'),
            ('linear:ENG-7:ev1', 'linear:ENG-7', 'linear', 120, 'rule_spawned'),
            ('linear:ENG-7:u', 'linear:ENG-7', 'linear', 130, 'queued'),
            ('github_pr:55:uncertain123', NULL, 'github_pr', 132, 'queued');
         INSERT INTO dispatch_queue VALUES
            ('linear:ENG-7', 'linear:ENG-7:u', 'linear', 'ENG-7', 'uncertain', '{payload}', 130, 130, 130),
            ('github_pr:55', 'github_pr:55:uncertain123', 'github_pr', 'PR #55', 'uncertain', '{payload}', 132, 132, 132);
         INSERT INTO dispatch_archive VALUES
            ('linear:ENG-1:ev2', 'linear:ENG-1', 'linear', 'ENG-1: older', '{payload}', 119),
            ('linear:ENG-7:ev1', 'linear:ENG-7', 'linear', 'ENG-7', '{payload}', 120),
            ('linear:ENG-7:u', 'linear:ENG-7', 'linear', 'ENG-7', '{payload}', 130),
            ('github_pr:55:uncertain123', 'github_pr:55', 'github_pr', 'PR #55', '{payload}', 132);

         INSERT INTO threads(item_key, source, status, created_unix_secs, github_pr_number,
                             github_head_oid, swarm_session_id, chat_title) VALUES
            ('github_pr:50', 'github_pr', 'open', 140, 50, 'newhead12345', 'sess-50', 'PR #50');
         INSERT INTO events VALUES ('github_pr:50:oldhead12345', NULL, 'github_pr', 135, 'dismissed');
         INSERT INTO dispatch_archive VALUES
            ('github_pr:50:oldhead12345', 'github_pr:50', 'github_pr', 'PR #50', '{payload}', 135);"
    ))
    .unwrap();
    drop(conn);

    for ev_key in ["linear:ENG-7:u", "github_pr:55:uncertain123"] {
        let after = post_route(
            &fixture.app,
            "/api/flow/events/dismiss",
            json!({ "event_key": ev_key, "confirm_uncertain": true }),
        )
        .await
        .unwrap()
        .0;
        assert_eq!(
            find_row(&after, "events", "event_key", ev_key)["can_resend"],
            false
        );
    }

    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(
        find_row(&snap, "items", "item_key", "linear:ENG-7")["can_resend"],
        false
    );

    assert_eq!(
        find_row(&snap, "events", "event_key", "github_pr:50:oldhead12345")["can_resend"],
        false
    );

    // 5. Guards: unconfirmed/delivery_failed chats, start_confirmation, and tombstoned holds are rejected.
    let start_hold_err = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "event_key": "start_confirmation:st-1" }),
    )
    .await
    .unwrap_err();
    assert_eq!(start_hold_err.status, StatusCode::CONFLICT);
    assert!(
        start_hold_err.body["error"]
            .as_str()
            .unwrap()
            .contains("Unconfirmed start holds")
    );

    for body in [
        json!({ "item_key": "slack_monitor:C1:1.0" }),
        json!({ "item_key": "linear:ENG-2" }),
        json!({ "item_key": "linear:ENG-7" }),
        json!({ "event_key": "linear:ENG-1:ev2" }),
        json!({ "event_key": "linear:ENG-7:u" }),
        json!({ "event_key": "github_pr:55:uncertain123" }),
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

    // 6. Workspace mismatch hides can_resend in snapshot, and corrupt config fails closed with 500.
    std::fs::write(
        dir.join("config.json"),
        r#"{"swarm":{"project_cwd":"/ws/other"},"github":{"repo":"acme/other"}}"#,
    )
    .unwrap();
    let other_ws = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(
        find_row(&other_ws, "items", "item_key", "github_pr:43")["can_resend"],
        false
    );

    std::fs::write(dir.join("config.json"), "{invalid json").unwrap();
    let corrupt_err = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "item_key": "linear:ENG-3" }),
    )
    .await
    .unwrap_err();
    assert_eq!(corrupt_err.status, StatusCode::INTERNAL_SERVER_ERROR);

    // 7. Verify swarm_session_id was cleared on linear:ENG-3 and foreign keys remain intact.
    let conn = Connection::open(&db_path).unwrap();
    let sid: String = conn
        .query_row(
            "SELECT swarm_session_id FROM threads WHERE item_key = 'linear:ENG-3'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert!(sid.is_empty());

    let fk_violations: Vec<String> = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(fk_violations.is_empty(), "FK violations: {fk_violations:?}");
}
