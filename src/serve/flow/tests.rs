use crate::serve::test_support::{Fixture, post_route};
use crate::serve::*;
use rusqlite::Connection;
use std::io::{Read, Write};
use std::net::TcpListener;

const FLOW_SCHEMA: &str = include_str!("assets/schema.sql");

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

#[tokio::test]
async fn flow_projects_live_lead_queue_status_onto_events_and_pending_list() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    // Events still carry stale 'queued_for_lead' from intake, while lead_queue reflects live state.
    conn.execute_batch(
        "INSERT INTO events VALUES
            ('ev-delivered', NULL, 'github_pr', 100, 'queued_for_lead'),
            ('ev-failed', NULL, 'github_pr', 150, 'queued_for_lead'),
            ('ev-pending', NULL, 'slack_mention', 200, 'queued_for_lead'),
            ('ev-starting', NULL, 'linear', 250, 'queued_for_lead');
         INSERT INTO lead_queue (event_key, source, item_key, title, payload, status, created_unix_secs, delivered_unix_secs) VALUES
            ('ev-delivered', 'github_pr', 'github_pr:10', 'PR #10: fix cache', '{}', 'delivered', 100, 105),
            ('ev-failed', 'github_pr', 'github_pr:11', 'PR #11: flaky test', '{}', 'failed', 150, 160),
            ('ev-pending', 'slack_mention', 'slack_mention:C1:1', 'Slack #eng: check auth', '{}', 'pending', 200, NULL),
            ('ev-starting', 'linear', 'linear:ENG-4', 'ENG-4: add retry', '{}', 'starting', 250, 251);",
    )
    .unwrap();
    drop(conn);

    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    let events = snap["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);

    let by_key = |rows: &[Value], key: &str| {
        rows.iter()
            .find(|e| e["event_key"] == key)
            .unwrap_or_else(|| panic!("missing event {key}"))
            .clone()
    };

    assert_eq!(
        by_key(events, "ev-delivered")["disposition"],
        "sent_to_lead"
    );
    assert_eq!(by_key(events, "ev-delivered")["item_key"], "github_pr:10");
    assert_eq!(by_key(events, "ev-delivered")["title"], "PR #10: fix cache");
    assert_eq!(by_key(events, "ev-failed")["disposition"], "lead_failed");

    // Pending queue holds only live pending/starting rows oldest-first; terminal rows stay in events.
    assert_eq!(snap["pending_total"], 2);
    let pending = snap["pending_events"].as_array().unwrap();
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0]["event_key"], "ev-pending");
    assert_eq!(pending[1]["event_key"], "ev-starting");

    // Unresolved delivered handoff appears in sent_events until resolved by a thread or decision event.
    assert_eq!(snap["sent_total"], 1);
    let sent = snap["sent_events"].as_array().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["event_key"], "ev-delivered");
    assert_eq!(sent[0]["item_key"], "github_pr:10");
    assert_eq!(sent[0]["delivered_unix_secs"], 105);

    // Resolving via Lead skip, repeat skip, cross-item follow-up (without clearing tracked A),
    // fast new-Lead skip before delivered_unix_secs, old all-digit session prefix, thread-only
    // resolution, two queued heads on one PR, and per-handoff fallback titles.
    let conn = Connection::open(dir.join("state.sqlite")).unwrap();

    conn.execute_batch(
        "INSERT INTO events VALUES ('lead_skip:github_pr:10@1100', NULL, 'github_pr', 110, 'lead_skipped: duplicate');
         INSERT INTO lead_queue VALUES (NULL, 'ev-del-repeat', 'github_pr', 'github_pr:10', 'PR #10 head2', '{}', 'delivered', 120, 135);
         INSERT INTO events VALUES ('lead_skip:github_pr:10@1300', NULL, 'github_pr', 120, 'lead_skipped: fast-same-sec');
         INSERT INTO lead_queue VALUES (NULL, 'ev-pr10-head3', 'github_pr', 'github_pr:10', 'PR #10 head3', '{}', 'delivered', 120, 136);
         INSERT INTO threads VALUES ('slack_mention:C1:1:1', 'slack_mention', 'open', 150, NULL, NULL, NULL, NULL, NULL, NULL, 'sess1234', NULL, 'chat', 'Tracked A', 0, NULL);
         INSERT INTO threads VALUES ('github_pr:10', 'github_pr', 'open', 90, NULL, NULL, NULL, NULL, NULL, NULL, '01912345', NULL, 'chat', 'PR #10', 0, NULL);
         INSERT INTO lead_queue VALUES (NULL, 'ev-thread-only', 'github_pr', 'github_pr:30', 'PR #30 thread only', '{}', 'delivered', 130, 131);
         INSERT INTO lead_queue VALUES (NULL, 'ev-thread-plus-skip', 'github_pr', 'github_pr:30', 'PR #30 nearby skip', '{}', 'delivered', 131, 131);
         INSERT INTO threads VALUES ('github_pr:30', 'github_pr', 'open', 132, NULL, NULL, NULL, NULL, NULL, NULL, 'sess-30', NULL, 'chat', 'PR #30', 0, NULL);
         INSERT INTO events VALUES ('lead_skip:github_pr:30@1330', NULL, 'github_pr', 133, 'lead_skipped: nearby-skip');
         INSERT INTO lead_queue VALUES (NULL, 'ev-tracked-a', 'slack_mention', 'slack_mention:C1:1:1', 'Tracked A new msg', '{}', 'delivered', 138, 139);
         INSERT INTO lead_queue VALUES (NULL, 'ev-del-fu', 'slack_mention', 'slack_mention:C1:1:2', 'Follow-up msg', '{}', 'delivered', 140, 145);
         INSERT INTO events VALUES ('lead_followup:slack_mention:C1:1:2:sess1234@1500', 'slack_mention:C1:1:1', 'slack_mention', 150, 'lead_followup');
         INSERT INTO lead_queue VALUES (NULL, 'ev-old-digit-sess', 'github_pr', 'github_pr:20', 'PR #20', '{}', 'delivered', 155, 156);
         INSERT INTO events VALUES ('lead_followup:github_pr:20:01912345', 'github_pr:10', 'github_pr', 158, 'lead_followup');
         INSERT INTO lead_queue VALUES (NULL, 'ev-dm-short', 'slack_mention', 'slack_mention:C2:1', 'Short key', '{}', 'delivered', 160, 165);
         INSERT INTO lead_queue VALUES (NULL, 'ev-dm-long', 'slack_mention', 'slack_mention:C2:1:2', 'Long key', '{}', 'delivered', 160, 165);
         INSERT INTO events VALUES ('lead_notify_dm:slack_mention:C2:1:2@1700', NULL, 'slack_mention', 170, 'lead_notified_dm');
         INSERT INTO events VALUES ('lead_skip:github_pr:40@1050', NULL, 'github_pr', 105, 'lead_skipped: old-before-handoff');
         INSERT INTO lead_queue VALUES (NULL, 'ev-pr40-newer', 'github_pr', 'github_pr:40', 'PR #40 newer', '{}', 'delivered', 140, 141);
         INSERT INTO lead_queue VALUES (NULL, 'ev-pr50-h1', 'github_pr', 'github_pr:50', 'PR #50 head1', '{}', 'delivered', 108, 108);
         INSERT INTO lead_queue VALUES (NULL, 'ev-pr50-h2', 'github_pr', 'github_pr:50', 'PR #50 head2', '{}', 'delivered', 109, 109);
         INSERT INTO events VALUES ('lead_skip:github_pr:50@1150', NULL, 'github_pr', 115, 'lead_skipped: h1-only');",
    )
    .unwrap();

    drop(conn);

    let resolved_snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(resolved_snap["sent_total"], 5);
    let remaining_keys: Vec<&str> = resolved_snap["sent_events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|r| r["item_key"].as_str().unwrap())
        .collect();
    assert_eq!(
        remaining_keys,
        vec![
            "slack_mention:C2:1",
            "github_pr:40",
            "slack_mention:C1:1:1",
            "github_pr:10",
            "github_pr:50",
        ]
    );

    // Rust emits parsed item_key, trigger_key, and 1-to-1 fallback titles without borrowing unresolved heads.
    let res_events = resolved_snap["events"].as_array().unwrap();
    assert_eq!(
        by_key(res_events, "lead_skip:github_pr:10@1100")["title"],
        "PR #10: fix cache"
    );
    assert_eq!(
        by_key(res_events, "lead_skip:github_pr:10@1300")["title"],
        "PR #10 head2"
    );
    assert_eq!(
        by_key(res_events, "lead_skip:github_pr:50@1150")["title"],
        "PR #50 head1"
    );

    let dm_ev = by_key(res_events, "lead_notify_dm:slack_mention:C2:1:2@1700");
    assert_eq!(dm_ev["item_key"], "slack_mention:C2:1:2");
    assert_eq!(dm_ev["trigger_key"], "slack_mention:C2:1:2");
    assert_eq!(dm_ev["title"], "Long key");

    let fu_ev = by_key(
        res_events,
        "lead_followup:slack_mention:C1:1:2:sess1234@1500",
    );
    assert_eq!(fu_ev["item_key"], "slack_mention:C1:1:1");
    assert_eq!(fu_ev["trigger_key"], "slack_mention:C1:1:2");

    // Legacy DBs without lead_queue still read cleanly with empty queue lists.
    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute("DROP TABLE lead_queue", []).unwrap();
    drop(conn);

    let legacy = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(legacy["pending_total"], 0);
    assert_eq!(legacy["sent_total"], 0);
    assert_eq!(legacy["pending_events"].as_array().unwrap().len(), 0);
    assert_eq!(legacy["sent_events"].as_array().unwrap().len(), 0);
    assert_eq!(legacy["events"].as_array().unwrap().len(), 12);
}

#[tokio::test]
async fn flow_events_page_returns_more_than_twenty_and_reports_totals() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    for i in 0..25 {
        conn.execute(
            "INSERT INTO events VALUES (?1, NULL, 'github_pr', ?2, 'ignored_paused')",
            rusqlite::params![format!("ev-bulk-{i}"), 1000 + i],
        )
        .unwrap();
    }
    drop(conn);

    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(snap["events"].as_array().unwrap().len(), 25);
    assert_eq!(snap["events_total"], 25);
    assert_eq!(snap["items_total"], 0);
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
