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
