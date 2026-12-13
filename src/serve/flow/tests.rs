use crate::serve::test_support::{Fixture, post_route};
use crate::serve::*;
use rusqlite::Connection;
use std::io::{Read, Write};
use std::net::TcpListener;

pub(super) const FLOW_SCHEMA: &str = include_str!("assets/schema.sql");

#[tokio::test]
async fn flow_setup_saves_config_writes_assets_and_reports_rows() {
    let fixture = Fixture::new();
    let work_dir = fixture.app.root.join("repo");
    std::fs::create_dir_all(&work_dir).unwrap();

    let _ = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({
            "step": "composio_project",
            "project_name": "acme_dev_project",
            "composio_bin": "/usr/local/bin/composio"
        }),
    )
    .await
    .unwrap();

    let res = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({
            "step": "workspace",
            "project_cwd": work_dir.to_string_lossy(),
            "repo": "acme/demo",
            "base_branch": "develop",
            "slack_role": "chat",
            "linear_role": "build",
            "github_role": "chat"
        }),
    )
    .await
    .unwrap();

    assert_eq!(res.0["config"]["repo"], "acme/demo");
    assert_eq!(res.0["config"]["base_branch"], "develop");

    let _ = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({
            "step": "slack",
            "enabled": true,
            "team_id": "T_ACME",
            "workspace_url": "https://acme.slack.com/",
            "user_id": "U_OWNER",
            "mention_names": ["alex"],
            "draft_dm_channel_id": "D_SELF",
            "ignore_own_messages": false
        }),
    )
    .await
    .unwrap();

    let _ = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({
            "step": "github",
            "enabled": true,
            "username": "alexdev",
            "trigger_on_review_requested": true,
            "trigger_on_assigned": true
        }),
    )
    .await
    .unwrap();

    let _ = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({
            "step": "linear",
            "enabled": true,
            "team_id": "team-1",
            "label_id": "lbl-1",
            "label_name": "ready-for-agent"
        }),
    )
    .await
    .unwrap();

    let _ = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({ "step": "bridge_install" }),
    )
    .await
    .unwrap();

    let dir = super::bridge_dir(&fixture.app);
    for (name, _, _) in super::setup::BRIDGE_FILES {
        assert!(dir.join(name).is_file(), "missing installed asset {name}");
    }
    assert!(dir.join("config.json").is_file());
    assert!(dir.join("prompts/lead.md").is_file());
    assert!(dir.join("prompts/slack-mention.md").is_file());
    assert!(dir.join("prompts/linear-task.md").is_file());
    assert!(dir.join("prompts/pr-review.md").is_file());

    let listener = std::fs::read_to_string(dir.join("run-listener.sh")).unwrap();
    assert!(listener.contains("export COMPOSIO_WEBHOOK_SECRET"));
    assert!(!listener.contains("--webhook-secret"));
    assert!(listener.contains("--project-name 'acme_dev_project'"));
    assert!(listener.contains("--trigger-slug SLACK_CHANNEL_MESSAGE_RECEIVED"));

    let setup_json = super::setup_read(State(fixture.app.clone()))
        .await
        .unwrap()
        .0;
    assert_eq!(
        setup_json["prefill"]["composio_project"],
        "acme_dev_project"
    );

    let rows = setup_json["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 8);

    for id in [
        "composio_project",
        "workspace",
        "slack",
        "github",
        "linear",
        "prompts",
        "bridge",
    ] {
        let row = rows.iter().find(|r| r["id"] == id).unwrap();
        assert_eq!(row["state"], "ok", "expected row {id} ok, got {row}");
        assert!(row["title"].as_str().is_some_and(|t| !t.is_empty()));
    }
}

#[tokio::test]
async fn flow_setup_rejects_unsafe_inputs_and_preserves_corrupt_config() {
    let fixture = Fixture::new();

    let bad_proj = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({ "step": "composio_project", "project_name": "foo; rm -rf /" }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_proj.status, StatusCode::BAD_REQUEST);

    for repo in ["not-a-repo", "acme/..", "acme/bad repo"] {
        let bad_repo = post_route(
            &fixture.app,
            "/api/flow/setup",
            json!({
                "step": "workspace",
                "project_cwd": fixture.app.root.to_string_lossy(),
                "repo": repo,
                "base_branch": "main"
            }),
        )
        .await
        .unwrap_err();
        assert_eq!(bad_repo.status, StatusCode::BAD_REQUEST, "repo={repo}");
    }

    let bad_field = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({ "step": "prompts", "secret_leak_sentinel": "SUPER_SECRET" }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_field.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!bad_field.body.to_string().contains("SUPER_SECRET"));

    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();
    let corrupt = "{ \"slack\": { \"team_id\": \"T_KEEP\", } }";
    std::fs::write(dir.join("config.json"), corrupt).unwrap();

    let err = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({ "step": "prompts", "overwrite": false }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
    assert_eq!(
        std::fs::read_to_string(dir.join("config.json")).unwrap(),
        corrupt
    );

    // Pause kill switch still works even when config.json is damaged and returns a full snapshot.
    let paused = post_route(&fixture.app, "/api/flow/pause", json!({}))
        .await
        .unwrap()
        .0;
    assert_eq!(paused["paused"], true);
    assert!(paused["items"].is_array());
    assert!(paused["bridge"]["listen_url"].is_string());
    assert!(dir.join("paused").is_file());
}

#[tokio::test]
async fn flow_pause_resume_and_sqlite_projection() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    conn.execute_batch(
        "INSERT INTO threads (
            item_key, source, status, swarm_session_id, source_url, created_unix_secs
         ) VALUES (
            'github_pr:10', 'github_pr', 'seeded', 'seeded',
            'https://github.com/acme/demo/pull/10', 100
         );
         INSERT INTO threads (
            item_key, source, status, chat_title, swarm_session_id, swarm_workspace,
            swarm_role, source_url, draft_pr_url, created_unix_secs
         ) VALUES (
            'slack_mention:C1:1:1', 'slack_mention', 'waiting', 'Slack #eng: fix retry',
            'sess-123', '/tmp/work/demo/wt/fix-retry', 'chat',
            'https://acme.slack.com/archives/C1/p1', 'https://github.com/acme/demo/pull/99', 200
         );",
    )
    .unwrap();

    conn.execute_batch(
        "INSERT INTO events VALUES (
            'slack_mention:C1:1', 'slack_mention:C1:1:1', 'slack_mention', 200, 'chat_starting'
         );
         INSERT INTO meta VALUES ('lead_session_id', 'lead-sess-1');",
    )
    .unwrap();
    drop(conn);

    let paused = post_route(&fixture.app, "/api/flow/pause", json!({}))
        .await
        .unwrap()
        .0;
    assert_eq!(paused["paused"], true);
    assert_eq!(paused["lead_session_id"], "lead-sess-1");
    assert_eq!(paused["waiting_total"], 1);
    assert_eq!(paused["items"].as_array().unwrap().len(), 1);
    assert_eq!(paused["items"][0]["status"], "waiting");
    assert_eq!(paused["items"][0]["swarm_session_id"], "sess-123");
    assert_eq!(paused["events"].as_array().unwrap().len(), 1);

    let resumed = post_route(&fixture.app, "/api/flow/resume", json!({}))
        .await
        .unwrap()
        .0;
    assert_eq!(resumed["paused"], false);
}

#[test]
fn probe_bridge_health_reads_split_header_and_body_writes() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut req = [0u8; 256];
        let _ = stream.read(&mut req);
        let body = r#"{"ok": true, "mode": "swarm"}"#;
        let headers = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(headers.as_bytes()).unwrap();
        stream.flush().unwrap();
        stream.write_all(body.as_bytes()).unwrap();
        stream.flush().unwrap();
    });

    assert!(super::setup::probe_bridge_health("127.0.0.1", port));
    server.join().unwrap();
}

#[test]
fn nudge_bridge_pump_sends_bearer_token() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = std::sync::mpsc::channel();

    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut req = [0u8; 512];
        let n = stream.read(&mut req).unwrap();
        let text = String::from_utf8_lossy(&req[..n]).into_owned();
        let ok = text.contains("POST /pump HTTP/1.1")
            && text.contains("Authorization: Bearer secret-tok");
        tx.send(ok).unwrap();

        let reply = if ok {
            "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{\"ok\":true}"
        } else {
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        };
        stream.write_all(reply.as_bytes()).unwrap();
    });

    super::setup::nudge_bridge_pump("127.0.0.1", port, "secret-tok");
    assert!(rx.recv().unwrap());
    server.join().unwrap();
}

#[tokio::test]
async fn flow_resend_and_dismiss_routes_update_lead_queue_and_validate_inputs() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let db_path = dir.join("state.sqlite");
    let conn = Connection::open(&db_path).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    conn.execute_batch(
        "INSERT INTO events VALUES
            ('ev-sent', NULL, 'github_pr', 100, 'queued_for_lead'),
            ('ev-failed', NULL, 'github_pr', 110, 'queued_for_lead'),
            ('ev-starting', NULL, 'linear', 120, 'queued_for_lead'),
            ('ev-resolved', NULL, 'github_pr', 130, 'queued_for_lead'),
            ('lead_skip:github_pr:12@140', NULL, 'github_pr', 140, 'lead_skipped: done');
         INSERT INTO lead_queue (event_key, source, item_key, title, payload, status, created_unix_secs, delivered_unix_secs) VALUES
            ('ev-sent', 'github_pr', 'github_pr:10', 'PR #10', 'payload', 'delivered', 100, 105),
            ('ev-failed', 'github_pr', 'github_pr:11', 'PR #11', 'payload', 'failed', 110, 115),
            ('ev-starting', 'linear', 'linear:ENG-1', 'ENG-1', 'payload', 'starting', 120, 121),
            ('ev-resolved', 'github_pr', 'github_pr:12', 'PR #12', 'payload', 'delivered', 130, 131);",
    )
    .unwrap();

    let old_sent_id: i64 = conn
        .query_row(
            "SELECT id FROM lead_queue WHERE event_key = 'ev-sent'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    drop(conn);

    // 1. Resend moves a delivered row back to pending with a fresh timestamp and higher autoincrement id.
    let resent = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "event_key": "ev-sent" }),
    )
    .await
    .unwrap()
    .0;

    assert_eq!(resent["sent_total"], 0);
    assert_eq!(resent["pending_total"], 2);
    let pending = resent["pending_events"].as_array().unwrap();
    let resent_row = pending
        .iter()
        .find(|r| r["event_key"] == "ev-sent")
        .expect("ev-sent should be pending");
    assert_eq!(resent_row["status"], "pending");
    assert!(resent_row["created_unix_secs"].as_i64().unwrap() > 105);

    let conn = Connection::open(&db_path).unwrap();
    let new_sent_id: i64 = conn
        .query_row(
            "SELECT id FROM lead_queue WHERE event_key = 'ev-sent'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    drop(conn);
    assert!(
        new_sent_id > old_sent_id,
        "resend must renew autoincrement id ({new_sent_id} > {old_sent_id})"
    );

    // Resending an already-pending row is idempotent.
    let resent_again = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "event_key": "ev-sent" }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(resent_again["pending_total"], 2);

    // 2. Dismiss removes a pending/failed/delivered row from the queue and projects 'dismissed' in events.
    let dismissed = post_route(
        &fixture.app,
        "/api/flow/events/dismiss",
        json!({ "event_key": "ev-sent" }),
    )
    .await
    .unwrap()
    .0;

    assert_eq!(dismissed["pending_total"], 1);
    assert_eq!(dismissed["sent_total"], 0);
    let ev_sent = dismissed["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event_key"] == "ev-sent")
        .expect("ev-sent should appear in events");
    assert_eq!(ev_sent["disposition"], "dismissed");

    // Dismissing again is idempotent; resending a dismissed or failed row re-queues it.
    let _ = post_route(
        &fixture.app,
        "/api/flow/events/dismiss",
        json!({ "event_key": "ev-sent" }),
    )
    .await
    .unwrap();

    let resent_failed = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "event_key": "ev-failed" }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(resent_failed["pending_total"], 2);

    // 3. Guard errors: cannot dismiss 'starting' or resend/dismiss already-resolved (409), unknown key (404), bad key (400).
    let conflict = post_route(
        &fixture.app,
        "/api/flow/events/dismiss",
        json!({ "event_key": "ev-starting" }),
    )
    .await
    .unwrap_err();
    assert_eq!(conflict.status, StatusCode::CONFLICT);

    let stale_resend = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "event_key": "ev-resolved" }),
    )
    .await
    .unwrap_err();
    assert_eq!(stale_resend.status, StatusCode::CONFLICT);

    let stale_dismiss = post_route(
        &fixture.app,
        "/api/flow/events/dismiss",
        json!({ "event_key": "ev-resolved" }),
    )
    .await
    .unwrap_err();
    assert_eq!(stale_dismiss.status, StatusCode::CONFLICT);

    let missing = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "event_key": "no-such-key" }),
    )
    .await
    .unwrap_err();
    assert_eq!(missing.status, StatusCode::NOT_FOUND);

    let bad = post_route(
        &fixture.app,
        "/api/flow/events/resend",
        json!({ "event_key": "   " }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad.status, StatusCode::BAD_REQUEST);

    // 4. Verify SQLite foreign key integrity after all writes (standard D2).
    let conn = Connection::open(&db_path).unwrap();
    let fk_violations: Vec<String> = conn
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .query_map([], |r| r.get::<_, String>(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(fk_violations.is_empty(), "FK violations: {fk_violations:?}");
}

#[tokio::test]
async fn flow_later_lead_decision_supersedes_earlier_unanswered_deliveries_for_same_item() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    // Exact PR #2519 timeline: head1 delivered with no decision, head2 spawned, head3 followed up.
    // Plus PR #2520 busy-Lead race (with two decisions at 210 & 211 and a dismissed predecessor):
    // head2 created@201 delivered@215 AFTER decisions must stay unresolved.

    conn.execute_batch(
        "INSERT INTO lead_queue VALUES
            (1, 'github_pr:2519:head1', 'github_pr', 'github_pr:2519', 'PR #2519 h1', '{}', 'delivered', 100, 100),
            (2, 'github_pr:2519:head2', 'github_pr', 'github_pr:2519', 'PR #2519 h2', '{}', 'delivered', 200, 200),
            (3, 'github_pr:2519:head3', 'github_pr', 'github_pr:2519', 'PR #2519 h3', '{}', 'delivered', 300, 300),
            (4, 'github_pr:2520:head0', 'github_pr', 'github_pr:2520', 'PR #2520 h0', '{}', 'dismissed', 190, 190),
            (5, 'github_pr:2520:head1', 'github_pr', 'github_pr:2520', 'PR #2520 h1', '{}', 'delivered', 200, 200),
            (6, 'github_pr:2520:head2', 'github_pr', 'github_pr:2520', 'PR #2520 h2', '{}', 'delivered', 201, 215);",
    )
    .unwrap();

    conn.execute_batch(
        "INSERT INTO threads (item_key, source, status, created_unix_secs, replied_unix_secs, swarm_start_id, swarm_session_id, chat_title) VALUES
            ('github_pr:2519', 'github_pr', 'replied', 310, 350, 'start-2519', 'sess2519-full', 'PR #2519');
         INSERT INTO events VALUES
            ('github_pr:2519:head1', NULL, 'github_pr', 100, 'queued_for_lead'),
            ('github_pr:2519:head2', NULL, 'github_pr', 200, 'queued_for_lead'),
            ('lead_spawn:github_pr:2519:start-2519', 'github_pr:2519', 'github_pr', 210, 'lead_spawned'),
            ('github_pr:2519:head3', NULL, 'github_pr', 300, 'queued_for_lead'),
            ('lead_followup:github_pr:2519:sess2519@310', 'github_pr:2519', 'github_pr', 310, 'lead_followup'),
            ('lead_skip:github_pr:2520@210', NULL, 'github_pr', 210, 'lead_skipped: dup'),
            ('lead_skip:github_pr:2520@211', NULL, 'github_pr', 211, 'lead_skipped: dup2');",
    )
    .unwrap();

    drop(conn);

    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    let sent_keys: Vec<&str> = snap["sent_events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["event_key"].as_str())
        .collect();

    assert_eq!(sent_keys, vec!["github_pr:2520:head2"]);

    let spawn_ev = snap["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["event_key"] == "lead_spawn:github_pr:2519:start-2519")
        .expect("spawn event present");
    assert_eq!(spawn_ev["matched_intake_key"], "github_pr:2519:head2");
    assert_eq!(
        spawn_ev["matched_intake_keys"],
        json!(["github_pr:2519:head1", "github_pr:2519:head2"])
    );
}
