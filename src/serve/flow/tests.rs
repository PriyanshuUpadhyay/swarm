use crate::serve::test_support::{Fixture, post_route};
use crate::serve::*;
use rusqlite::Connection;
use std::collections::BTreeSet;
use std::io::{Read, Write};
use std::net::TcpListener;
use swarm::agent_state::AgentState;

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

    let by_key = |key: &str| {
        events
            .iter()
            .find(|e| e["event_key"] == key)
            .unwrap_or_else(|| panic!("missing event {key}"))
    };

    assert_eq!(by_key("ev-delivered")["disposition"], "sent_to_lead");
    assert_eq!(by_key("ev-delivered")["item_key"], "github_pr:10");
    assert_eq!(by_key("ev-delivered")["title"], "PR #10: fix cache");
    assert_eq!(by_key("ev-failed")["disposition"], "lead_failed");

    // Pending queue holds only live pending/starting rows oldest-first; terminal rows stay in events.
    assert_eq!(snap["pending_total"], 2);
    let pending = snap["pending_events"].as_array().unwrap();
    assert_eq!(pending.len(), 2);
    assert_eq!(pending[0]["event_key"], "ev-pending");
    assert_eq!(pending[1]["event_key"], "ev-starting");

    // Unresolved delivered handoff appears in sent_events until resolved by a thread or decision event.
    let sent = snap["sent_events"].as_array().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0]["event_key"], "ev-delivered");
    assert_eq!(sent[0]["item_key"], "github_pr:10");
    assert_eq!(sent[0]["delivered_unix_secs"], 105);

    // Resolving github_pr:10 via a Lead skip removes it from unresolved sent_events.
    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute(
        "INSERT INTO events VALUES ('lead_skip:github_pr:10', NULL, 'github_pr', 110, 'lead_skipped: duplicate')",
        [],
    )
    .unwrap();
    drop(conn);

    let resolved_snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(resolved_snap["sent_events"].as_array().unwrap().len(), 0);

    // Legacy DBs without lead_queue still read cleanly with an empty pending list.
    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute("DROP TABLE lead_queue", []).unwrap();
    drop(conn);

    let legacy = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(legacy["pending_total"], 0);
    assert_eq!(legacy["pending_events"].as_array().unwrap().len(), 0);
    assert_eq!(legacy["sent_events"].as_array().unwrap().len(), 0);
    assert_eq!(legacy["events"].as_array().unwrap().len(), 5);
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

#[tokio::test]
async fn flow_cross_layer_contracts_stay_in_sync() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));

    // 1. BRIDGE_FILES includes every Python asset (except tests) and schema.sql.
    let assets_dir = manifest_dir.join("src/serve/flow/assets");
    let listed: BTreeSet<&str> = super::setup::BRIDGE_FILES
        .iter()
        .map(|(n, _, _)| *n)
        .collect();

    for entry in std::fs::read_dir(&assets_dir).unwrap() {
        let path = entry.unwrap().path();
        if !path.is_file() {
            continue;
        }
        let name = path.file_name().unwrap().to_str().unwrap();
        if (name.ends_with(".py") && !name.starts_with("test_")) || name == "schema.sql" {
            assert!(listed.contains(name), "BRIDGE_FILES missing {name}");
        }
    }

    // 2. Python wire agent-state words match Rust AgentState::as_sql.
    let clients_py = std::fs::read_to_string(assets_dir.join("flow_clients.py")).unwrap();
    for state in [
        AgentState::Working,
        AgentState::waiting(None),
        AgentState::DONE,
        AgentState::Failed(None),
    ] {
        let word = state.as_sql();
        assert!(
            clients_py.contains(&format!("\"{word}\"")),
            "flow_clients.py missing AgentState::as_sql word {word}"
        );
    }

    // 3. SetupPrefill keys and step IDs match web/src/core/flow.ts and flow-setup-dialog.tsx.
    let fixture = Fixture::new();
    let setup_json = super::setup_read(State(fixture.app.clone()))
        .await
        .unwrap()
        .0;
    let flow_ts = std::fs::read_to_string(manifest_dir.join("web/src/core/flow.ts")).unwrap();
    for key in setup_json["prefill"].as_object().unwrap().keys() {
        assert!(
            flow_ts.contains(&format!("  {key}:")),
            "web/src/core/flow.ts SetupPrefill missing key {key}"
        );
    }

    let dialog_tsx =
        std::fs::read_to_string(manifest_dir.join("web/src/react/flow-setup-dialog.tsx")).unwrap();
    for row in setup_json["rows"].as_array().unwrap() {
        let step = row["action"]["step"].as_str().unwrap();
        assert!(
            dialog_tsx.contains(&format!("\"{step}\"")),
            "flow-setup-dialog.tsx missing step {step}"
        );
    }

    let delivery_py = std::fs::read_to_string(assets_dir.join("flow_delivery.py")).unwrap();
    let store_py = std::fs::read_to_string(assets_dir.join("flow_store.py")).unwrap();
    let py_statuses = format!("{delivery_py}\n{store_py}");

    for status in [
        "starting",
        "open",
        "waiting",
        "replied",
        "done",
        "skipped",
        "start_failed",
        "delivery_failed",
        "missing",
        "ended_empty",
    ] {
        assert!(
            py_statuses.contains(status),
            "Python bridge missing status {status}"
        );
        assert!(
            flow_ts.contains(&format!("\"{status}\"")),
            "flow.ts FlowItemStatus missing {status}"
        );
    }

    let flow_rs = std::fs::read_to_string(manifest_dir.join("src/serve/flow.rs")).unwrap();
    let lead_py = std::fs::read_to_string(assets_dir.join("flow_lead.py")).unwrap();
    let ctl_py = std::fs::read_to_string(assets_dir.join("flow_ctl.py")).unwrap();
    let intake_py = std::fs::read_to_string(assets_dir.join("flow_intake.py")).unwrap();
    let github_py = std::fs::read_to_string(assets_dir.join("flow_github.py")).unwrap();
    let py_queue = format!("{store_py}\n{lead_py}");
    let py_dispositions = format!("{ctl_py}\n{intake_py}\n{github_py}\n{lead_py}");

    for status in ["pending", "starting"] {
        assert!(
            py_queue.contains(&format!("'{status}'"))
                || py_queue.contains(&format!("\"{status}\"")),
            "Python lead queue missing live status {status}"
        );
        assert!(
            flow_rs.contains(&format!("'{status}'")),
            "flow.rs missing live queue status {status}"
        );
        assert!(
            flow_ts.contains(&format!("\"{status}\"")),
            "flow.ts pendingStatusMeta missing live queue status {status}"
        );
    }

    for (queue_status, disposition) in [("delivered", "sent_to_lead"), ("failed", "lead_failed")] {
        assert!(
            lead_py.contains(&format!("\"{queue_status}\"")),
            "flow_lead.py missing terminal queue status {queue_status}"
        );
        assert!(
            flow_rs.contains(&format!("WHEN '{queue_status}' THEN '{disposition}'")),
            "flow.rs missing projection {queue_status} -> {disposition}"
        );
        assert!(
            flow_ts.contains(&format!("\"{disposition}\"")),
            "flow.ts eventStatusMeta missing projected disposition {disposition}"
        );
    }

    for disposition in [
        "lead_spawned",
        "lead_followup",
        "lead_notified_dm",
        "ignored_paused",
        "seeded",
        "intake_failed",
    ] {
        assert!(
            py_dispositions.contains(&format!("\"{disposition}\"")),
            "Python emitters missing disposition {disposition}"
        );
        assert!(
            flow_ts.contains(&format!("\"{disposition}\"")),
            "flow.ts eventStatusMeta missing disposition {disposition}"
        );
    }

    // 4. FlowConfig JSON contains every key read by bridge.py.
    let env = super::setup::FlowEnv::for_app(&fixture.app);
    let cfg_json = serde_json::to_value(super::setup::FlowConfig::default_for(&env)).unwrap();

    for key in [
        "listen_host",
        "listen_port",
        "pause_file",
        "prompts_dir",
        "composio_bin",
        "gh_bin",
        "webhook_secret_keychain_service",
        "linear_poll_interval_secs",
        "github_poll_interval_secs",
        "watcher_interval_secs",
    ] {
        assert!(cfg_json.get(key).is_some(), "FlowConfig missing key {key}");
    }

    for key in [
        "api_url",
        "token_path",
        "project_cwd",
        "start_timeout_secs",
        "roles",
    ] {
        assert!(
            cfg_json["swarm"].get(key).is_some(),
            "FlowConfig.swarm missing key {key}"
        );
    }
}
