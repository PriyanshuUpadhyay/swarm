use super::tests::FLOW_SCHEMA;
use crate::serve::test_support::{Fixture, post_route};
use crate::serve::*;
use rusqlite::Connection;

async fn upgrade_fixture() -> Fixture {
    let fixture = Fixture::new();
    let _ = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({ "step": "composio_project", "project_name": "acme_dev_project" }),
    )
    .await
    .unwrap();

    let _ = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({
            "step": "workspace",
            "project_cwd": fixture.app.root,
            "repo": "acme/demo",
            "base_branch": "develop",
            "slack_role": "chat",
            "linear_role": "build",
            "github_role": "chat"
        }),
    )
    .await
    .unwrap();

    fixture
}

#[tokio::test]
async fn upgrade_waits_for_legacy_work_before_replacing_the_bridge() {
    let fixture = upgrade_fixture().await;
    let dir = super::bridge_dir(&fixture.app);
    let db = Connection::open(dir.join("state.sqlite")).unwrap();
    db.execute_batch(FLOW_SCHEMA).unwrap();
    db.execute_batch(
        "CREATE TABLE lead_queue(id INTEGER PRIMARY KEY, event_key TEXT UNIQUE NOT NULL,
             source TEXT, item_key TEXT, title TEXT, payload TEXT, status TEXT,
             created_unix_secs INTEGER, delivered_unix_secs INTEGER);
         INSERT INTO lead_queue VALUES
            (1, 'new', 'github_pr', 'github_pr:7', 'PR 7', '{}', 'pending', 10, NULL);",
    )
    .unwrap();
    std::fs::write(dir.join("bridge.py"), "old").unwrap();
    std::fs::write(dir.join("flow_ctl.py"), "helper").unwrap();
    std::fs::write(dir.join("flow_chats.py"), "helper dependency").unwrap();

    let install = json!({ "step": "bridge_install" });
    let blocked = async || {
        let result = post_route(&fixture.app, "/api/flow/setup", install.clone()).await;
        assert!(dir.join("flow_ctl.py").is_file());
        assert!(dir.join("flow_chats.py").is_file());
        assert_eq!(
            std::fs::read_to_string(dir.join("bridge.py")).unwrap(),
            "old"
        );
        assert_eq!(result.unwrap_err().status, StatusCode::BAD_REQUEST);
    };

    for status in ["pending", "starting", "delivered"] {
        db.execute("UPDATE lead_queue SET status = ?1", [status])
            .unwrap();
        blocked().await;
    }

    // A prior decision, even in the same second, cannot clear the next intake.
    db.execute_batch(
        "UPDATE lead_queue SET delivered_unix_secs = 20;
         INSERT INTO events VALUES
            ('lead_skip:github_pr:7@100', NULL, 'github_pr', 19, 'lead_skipped: old'),
            ('lead_skip:github_pr:7@101', NULL, 'github_pr', 20, 'lead_skipped: prior'),
            ('new', NULL, 'github_pr', 20, 'queued_for_lead');
         INSERT INTO threads(item_key, source, status, created_unix_secs, swarm_session_id)
            VALUES ('github_pr:7', 'github_pr', 'seeded', 21, 'seeded');",
    )
    .unwrap();
    blocked().await;

    // Intake precedes this decision, but delivery may have followed it in the same second.
    db.execute_batch(
        "INSERT INTO events VALUES
            ('lead_skip:github_pr:7@102', NULL, 'github_pr', 20, 'lead_skipped: previous');
         UPDATE threads SET status = 'open', created_unix_secs = 20;",
    )
    .unwrap();
    blocked().await;

    let recovery = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(recovery["sent_total"], 1);
    assert_eq!(recovery["sent_capped"], false);
    assert_eq!(recovery["sent_events"][0]["event_key"], "new");
    assert_eq!(recovery["sent_events"][0]["delivered_unix_secs"], 20);

    // A follow-up reopens the tracked thread, but only decides the triggering item.
    db.execute_batch(
        "UPDATE threads SET status = 'open', swarm_session_id = 'abcdef12-rest';
         INSERT INTO lead_queue VALUES
            (2, 'reply', 'slack_mention', 'slack_mention:C1:1:2', 'Reply', '{}', 'delivered', 20, 20);
         INSERT INTO events VALUES
            ('lead_followup:slack_mention:C1:1:2:abcdef12@123', 'github_pr:7',
             'slack_mention', 21, 'lead_followup');",
    )
    .unwrap();
    blocked().await;

    db.execute_batch(
        "INSERT INTO lead_queue VALUES
            (3, 'skip', 'linear', 'linear:X', 'Skip', '{}', 'delivered', 10, NULL),
            (4, 'dm', 'linear', 'linear:Y', 'DM', '{}', 'delivered', 10, 11),
            (5, 'spawn', 'github_pr', 'github_pr:8', 'PR 8', '{}', 'delivered', 10, 11),
            (6, 'review', 'github_pr', 'github_pr:9', 'PR 9', '{}', 'delivered', 10, 11),
            (7, 'thread', 'github_pr', 'github_pr:10', 'PR 10', '{}', 'delivered', 10, 11),
            (8, 'old-reply', 'linear', 'linear:Z', 'Reply', '{}', 'delivered', 10, 11);
         INSERT INTO threads(item_key, source, status, created_unix_secs) VALUES
            ('github_pr:8', 'github_pr', 'done', 9),
            ('github_pr:9', 'github_pr', 'done', 9),
            ('github_pr:10', 'github_pr', 'done', 12);",
    )
    .unwrap();

    db.execute_batch(
        "INSERT INTO events VALUES
            ('lead_skip:github_pr:7@125', NULL, 'github_pr', 22, 'lead_skipped: done'),
            ('lead_skip:linear:X', NULL, 'linear', 12, 'lead_skipped: duplicate'),
            ('lead_notify_dm:linear:Y@126', NULL, 'linear', 12, 'lead_notified_dm'),
            ('lead_spawn:github_pr:8:start', 'github_pr:8', 'github_pr', 12, 'lead_spawned'),
            ('review', 'github_pr:9', 'github_pr', 12, 'review_chat_starting'),
            ('lead_followup:linear:Z:abcdef12', 'github_pr:7', 'linear', 12, 'lead_followup');",
    )
    .unwrap();
    let _ = post_route(&fixture.app, "/api/flow/setup", install)
        .await
        .unwrap();
    assert!(!dir.join("flow_ctl.py").exists());
}

#[tokio::test]
async fn installer_reports_failure_to_remove_obsolete_script() {
    let fixture = upgrade_fixture().await;
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir(dir.join("flow_ctl.py")).unwrap();
    let err = post_route(
        &fixture.app,
        "/api/flow/setup",
        json!({ "step": "bridge_install" }),
    )
    .await
    .unwrap_err();
    assert_eq!(err.status, StatusCode::INTERNAL_SERVER_ERROR);
}
