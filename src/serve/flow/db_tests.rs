use super::tests::FLOW_SCHEMA;
use crate::serve::test_support::{Fixture, post_route};
use crate::serve::*;
use rusqlite::Connection;

#[tokio::test]
async fn uncertain_resume_keeps_its_slot_until_explicit_dismissal() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("state.sqlite");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();
    conn.execute_batch(
        "INSERT INTO threads(item_key, source, status, created_unix_secs)
            VALUES ('linear:1', 'linear', 'replied', 100);
         INSERT INTO events VALUES ('e', NULL, 'linear', 110, 'queued');
         INSERT INTO dispatch_queue VALUES ('linear:1', 'e', 'linear', 'ENG-1', 'queued', '{}', 110, 110, 110);",
    )
    .unwrap();

    let dismiss = |body| post_route(&fixture.app, "/api/flow/events/dismiss", body);
    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    let queued = &snap["pending_events"][0];
    assert_eq!(queued["status"], "queued");
    let stale = json!({ "event_key": queued["event_key"] });

    conn.execute_batch(
        "UPDATE dispatch_queue SET status = 'resuming';
         INSERT INTO dispatch_attempts VALUES ('e', 0, 'linear:1', 0);",
    )
    .unwrap();
    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(snap["pending_events"][0]["status"], "dispatching");
    let err = dismiss(stale.clone()).await.unwrap_err();
    assert_eq!(err.status, StatusCode::CONFLICT);

    // The resume was accepted, but the chair has not appeared yet.
    conn.execute_batch(
        "UPDATE dispatch_attempts SET resume_accepted = 1;
         UPDATE dispatch_queue SET status = 'queued';",
    )
    .unwrap();
    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(snap["pending_events"][0]["status"], "dispatching");

    let confirmed = json!({ "event_key": "e", "confirm_uncertain": true });
    for body in [stale.clone(), confirmed.clone()] {
        let err = dismiss(body).await.unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
    }

    conn.execute("UPDATE dispatch_queue SET status = 'uncertain'", [])
        .unwrap();
    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(snap["pending_events"][0]["status"], "uncertain");

    for body in [
        stale,
        json!({ "event_key": "e", "confirm_uncertain": false }),
    ] {
        let err = dismiss(body).await.unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
    }

    let reservations = || {
        conn.query_row("SELECT COUNT(*) FROM dispatch_attempts", [], |r| {
            r.get::<_, i64>(0)
        })
        .unwrap()
    };
    assert_eq!(reservations(), 1);

    let dismissed = dismiss(confirmed).await.unwrap().0;
    assert_eq!(dismissed["events"][0]["disposition"], "dismissed");
    assert_eq!(reservations(), 0);
}

#[tokio::test]
async fn flow_projects_dispatch_queue_events_and_holding_workers() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    conn.execute_batch(
        "INSERT INTO threads(item_key, source, status, created_unix_secs, source_url, github_pr_number,
                             github_head_oid, swarm_start_id, swarm_session_id, swarm_role, chat_title) VALUES
            ('github_pr:30', 'github_pr', 'open', 132, 'https://github.com/acme/demo/pull/30',
             30, 'abc123', 'start-30', 'sess-30', 'chat', 'Review PR #30'),
            ('github_pr:seeded', 'github_pr', 'done', 80, NULL, NULL, NULL, NULL, 'seeded', 'chat', 'Seeded PR');

         INSERT INTO events VALUES
            ('ev-debouncing', NULL, 'github_pr', 100, 'debouncing'),
            ('ev-queued', NULL, 'linear', 110, 'queued'),
            ('ev-skipped', NULL, 'github_pr', 120, 'rule_skipped: release branch PR'),
            ('ev-spawned', 'github_pr:30', 'github_pr', 132, 'rule_spawned');
         INSERT INTO dispatch_queue VALUES
            ('github_pr:10', 'ev-debouncing', 'github_pr', 'PR #10: fix cache', 'debouncing', '{}', 100, 100, 160),
            ('linear:ENG-4', 'ev-queued', 'linear', 'ENG-4: add retry', 'queued', '{}', 110, 110, 110);",
    )
    .unwrap();
    drop(conn);

    fixture.app.hub.lock().unwrap().agents = json!({
        "sess-30": [
            { "id": "orchestrator", "role": "chair", "alive": true, "state": "working" },
            { "id": "w-empty", "role": "worker", "alive": true, "state": "" },
            { "id": "w-upper", "role": "worker", "alive": true, "state": "Working" },
            { "id": "w-blocked", "role": "worker", "alive": true, "state": "blocked" },
            { "id": "w-done", "role": "worker", "alive": true, "state": "done", "background": 1 },
            { "id": "w-dead", "role": "worker", "alive": false, "state": "working" }
        ]
    });

    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(snap["pending_total"], 2);
    let pending = snap["pending_events"].as_array().unwrap();
    assert_eq!(pending.len(), 2);
    // Ordered by ready_after_unix_secs ASC: ev-queued (110) before ev-debouncing (160).
    assert_eq!(pending[0]["event_key"], "ev-queued");
    assert_eq!(pending[0]["status"], "queued");
    assert_eq!(pending[1]["event_key"], "ev-debouncing");
    assert_eq!(pending[1]["status"], "debouncing");
    assert_eq!(pending[1]["ready_after_unix_secs"], 160);

    // Live dispatch_queue events are excluded from events list and events_total.
    let events = snap["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(snap["events_total"], 2);
    assert_eq!(events[0]["event_key"], "ev-spawned");
    assert_eq!(events[0]["title"], "Review PR #30");
    assert_eq!(events[1]["event_key"], "ev-skipped");

    // Server strips 'seeded' sentinel and computes holding_worker_ids on delivery_pending items.
    let items = snap["items"].as_array().unwrap();
    let seeded_item = items
        .iter()
        .find(|it| it["item_key"] == "github_pr:seeded")
        .unwrap();
    assert!(seeded_item["swarm_session_id"].is_null());
    assert_eq!(seeded_item.get("swarm_start_id"), Some(&Value::Null));
    assert_eq!(seeded_item["delivery_pending"], false);

    let pr30 = items
        .iter()
        .find(|it| it["item_key"] == "github_pr:30")
        .unwrap();
    assert_eq!(pr30["swarm_start_id"], "start-30");
    assert_eq!(pr30["delivery_pending"], true);
    assert_eq!(
        pr30["holding_worker_ids"],
        json!(["w-empty", "w-upper", "w-blocked"])
    );

    // Legacy DBs without dispatch_queue still read cleanly.
    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute_batch(
        "DROP TABLE dispatch_queue;
         CREATE TABLE lead_queue(event_key TEXT PRIMARY KEY, title TEXT, status TEXT);
         INSERT INTO events VALUES ('ev-unconfirmed', NULL, 'linear', 90, 'queued');
         INSERT INTO lead_queue VALUES ('ev-unconfirmed', 'Earlier request', 'send_unconfirmed'),
                                       ('ev-queued', 'Prior Linear request', 'dismissed'),
                                       ('ev-debouncing', 'Previous review', 'failed');",
    )
    .unwrap();
    drop(conn);

    let legacy = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(legacy["pending_total"], 0);
    assert_eq!(legacy["pending_events"].as_array().unwrap().len(), 0);
    let history = legacy["events"].as_array().unwrap();
    assert_eq!(history.len(), 5);
    assert_eq!(history[4]["disposition"], "lead_unconfirmed");
    assert_eq!(history[2]["disposition"], "dismissed");
    assert_eq!(history[2]["title"], "Prior Linear request");
    assert_eq!(history[3]["disposition"], "lead_failed");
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

    conn.execute_batch(
        "INSERT INTO events VALUES ('ev-live-pend', NULL, 'github_pr', 2000, 'queued');
         INSERT INTO dispatch_queue VALUES ('github_pr:99', 'ev-live-pend', 'github_pr', 'Live pending', 'queued', '{}', 2000, 2000, 2000);",
    )
    .unwrap();
    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(snap["events"].as_array().unwrap().len(), 25);
    assert_eq!(snap["events_total"], 25);
    assert_eq!(snap["pending_total"], 1);
    assert_eq!(snap["items_total"], 0);

    // A hold behind 50 older starts must be reachable without dismissing any of them.
    conn.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i + 1 FROM n WHERE i < 50)
         INSERT INTO events SELECT 'linear:' || i, NULL, 'linear', 2000 + i, 'queued' FROM n;
         INSERT INTO dispatch_queue
            SELECT event_key, event_key, source, event_key,
                   CASE WHEN event_key = 'linear:50' THEN 'uncertain' ELSE 'queued' END,
                   '{}', received_unix_secs, received_unix_secs, received_unix_secs
            FROM events WHERE source = 'linear';",
    )
    .unwrap();

    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(snap["pending_total"], 51);
    let pending = snap["pending_events"].as_array().unwrap();
    assert_eq!(pending.len(), 50);
    assert_eq!(pending[0]["event_key"], "linear:50");
    assert_eq!(pending[1]["event_key"], "ev-live-pend");
    assert_eq!(pending[49]["event_key"], "linear:48");
}
