use crate::serve::test_support::{Fixture, post_route};
use crate::serve::*;
use rusqlite::Connection;

#[tokio::test]
async fn flow_setup_saves_config_writes_assets_and_reports_rows() {
    let fixture = Fixture::new();
    let work_dir = fixture.app.root.join("repo");
    std::fs::create_dir_all(&work_dir).unwrap();

    let res = post_route(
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
    assert_eq!(res.0["config"]["composio_project"], "acme_dev_project");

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
    assert!(dir.join("bridge.py").is_file());
    assert!(dir.join("config.json").is_file());
    assert!(dir.join("prompts/slack-mention.md").is_file());
    assert!(dir.join("prompts/linear-task.md").is_file());
    assert!(dir.join("prompts/pr-review.md").is_file());
    let listener = std::fs::read_to_string(dir.join("run-listener.sh")).unwrap();
    assert!(listener.contains("--project-name 'acme_dev_project'"));
    assert!(listener.contains("--trigger-slug SLACK_CHANNEL_MESSAGE_RECEIVED"));

    let setup_json = super::setup_read(State(fixture.app.clone()))
        .await
        .unwrap()
        .0;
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
    }
}

#[tokio::test]
async fn flow_setup_rejects_unsafe_project_name_and_bad_repo() {
    let fixture = Fixture::new();

    let bad_proj = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({ "step": "composio_project", "project_name": "foo; rm -rf /" }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_proj.status, StatusCode::BAD_REQUEST);

    let bad_repo = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({
            "step": "workspace",
            "project_cwd": fixture.app.root.to_string_lossy(),
            "repo": "not-a-repo",
            "base_branch": "main"
        }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_repo.status, StatusCode::BAD_REQUEST);

    let bad_field = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({ "step": "prompts", "secret_leak_sentinel": "SUPER_SECRET" }),
    )
    .await
    .unwrap_err();
    assert_eq!(bad_field.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(!bad_field.body.to_string().contains("SUPER_SECRET"));
}

#[tokio::test]
async fn flow_pause_resume_and_sqlite_projection() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute_batch(
        "CREATE TABLE threads (
            item_key TEXT PRIMARY KEY,
            source TEXT NOT NULL,
            status TEXT NOT NULL,
            chat_title TEXT,
            swarm_session_id TEXT,
            swarm_workspace TEXT,
            swarm_role TEXT,
            source_url TEXT,
            draft_pr_url TEXT,
            created_unix_secs INTEGER NOT NULL,
            replied_unix_secs INTEGER
        );
        CREATE TABLE events (
            event_key TEXT PRIMARY KEY,
            item_key TEXT REFERENCES threads(item_key),
            source TEXT NOT NULL,
            received_unix_secs INTEGER NOT NULL,
            disposition TEXT NOT NULL
        );
        INSERT INTO threads VALUES (
            'github_pr:10', 'github_pr', 'seeded', NULL, 'seeded', NULL, NULL,
            'https://github.com/acme/demo/pull/10', NULL, 100, NULL
        );
        INSERT INTO threads VALUES (
            'slack_mention:C1:1:1', 'slack_mention', 'waiting', 'Slack #eng: fix retry',
            'sess-123', '/tmp/work/demo/wt/fix-retry', 'chat',
            'https://acme.slack.com/archives/C1/p1', 'https://github.com/acme/demo/pull/99',
            200, NULL
        );
        INSERT INTO events VALUES (
            'slack_mention:C1:1', 'slack_mention:C1:1:1', 'slack_mention', 200, 'chat_starting'
        );",
    )
    .unwrap();
    drop(conn);

    let paused = post_route(&fixture.app, "/api/flow/pause", json!({}))
        .await
        .unwrap()
        .0;
    assert_eq!(paused["paused"], true);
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
