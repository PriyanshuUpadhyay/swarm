use super::tests::FLOW_SCHEMA;
use crate::serve::test_support::Fixture;
use crate::serve::*;
use rusqlite::Connection;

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
    assert_eq!(by_key(events, "ev-delivered")["unresolved"], true);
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
         INSERT INTO lead_queue VALUES (NULL, 'ev-pr50-h2', 'github_pr', 'github_pr:50', 'PR #50 head2', '{}', 'delivered', 109, 116);
         INSERT INTO lead_queue VALUES (NULL, 'ev-pr50-pend', 'github_pr', 'github_pr:50', 'PR #50 pending', '{}', 'pending', 110, NULL);
         INSERT INTO events VALUES ('lead_skip:github_pr:50@1150', NULL, 'github_pr', 115, 'lead_skipped: h1-only');
         INSERT INTO lead_queue VALUES (NULL, 'ev-pr60-h1', 'github_pr', 'github_pr:60', 'PR #60 head1', '{}', 'delivered', 108, 108);
         INSERT INTO lead_queue VALUES (NULL, 'ev-pr60-h2', 'github_pr', 'github_pr:60', 'PR #60 head2', '{}', 'delivered', 109, 109);
         INSERT INTO events VALUES ('lead_skip:github_pr:60@1', NULL, 'github_pr', 115, 'lead_skipped: first');
         INSERT INTO events VALUES ('lead_skip:github_pr:60@2', NULL, 'github_pr', 115, 'lead_skipped: second');
         INSERT INTO lead_queue VALUES (NULL, 'ev-pr70-h1', 'github_pr', 'github_pr:70', 'PR #70 head1', '{}', 'delivered', 100, 100);
         INSERT INTO lead_queue VALUES (NULL, 'ev-pr70-h2', 'github_pr', 'github_pr:70', 'PR #70 head2', '{}', 'delivered', 101, 111);
         INSERT INTO threads VALUES ('github_pr:70', 'github_pr', 'open', 102, NULL, NULL, NULL, NULL, NULL, 'start-70', 'sess-70', NULL, 'chat', 'PR #70', 0, NULL);
         INSERT INTO events VALUES ('lead_spawn:github_pr:70:start-70', 'github_pr:70', 'github_pr', 110, 'lead_spawned');
         INSERT INTO threads VALUES ('github_pr:seeded', 'github_pr', 'done', 80, NULL, NULL, NULL, NULL, NULL, NULL, 'seeded', NULL, 'chat', 'Seeded PR', 0, NULL);",
    )
    .unwrap();

    drop(conn);

    // Seed live agents in hub to test child-worker holding_worker_ids parity with flow_delivery.py (chair shown separately).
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

    let resolved_snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(resolved_snap["sent_total"], 6);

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
            "github_pr:70",
        ]
    );

    // Rust emits parsed item_key, trigger_key, matched_intake_key, and 1-to-1 delivered fallback titles.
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
    assert_eq!(
        by_key(res_events, "lead_skip:github_pr:50@1150")["matched_intake_key"],
        "ev-pr50-h1"
    );

    // Same-timestamp skips pair 1-to-1 chronologically; unmatched legacy skip keeps null title.
    assert_eq!(
        by_key(res_events, "lead_skip:github_pr:60@1")["title"],
        "PR #60 head1"
    );
    assert_eq!(
        by_key(res_events, "lead_skip:github_pr:60@2")["title"],
        "PR #60 head2"
    );
    assert!(by_key(res_events, "lead_skip:github_pr:40@1050")["title"].is_null());

    // Server strips 'seeded' session sentinel and computes holding_worker_ids on delivery_pending items.
    let items = resolved_snap["items"].as_array().unwrap();
    let seeded_item = items
        .iter()
        .find(|it| it["item_key"] == "github_pr:seeded")
        .unwrap();
    assert!(seeded_item["swarm_session_id"].is_null());
    assert_eq!(seeded_item["delivery_pending"], false);

    let pr30_item = items
        .iter()
        .find(|it| it["item_key"] == "github_pr:30")
        .unwrap();
    assert_eq!(pr30_item["delivery_pending"], true);
    assert_eq!(
        pr30_item["holding_worker_ids"],
        json!(["w-empty", "w-upper", "w-blocked"])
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

    let legacy_events = legacy["events"].as_array().unwrap();
    assert_eq!(legacy_events.len(), 15);
    assert!(legacy_events[0].get("matched_intake_key").is_none());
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

    // One live pending queue row with a matching events row must be subtracted from events_total.
    conn.execute_batch(
        "INSERT INTO events VALUES ('ev-live-pend', NULL, 'github_pr', 2000, 'queued_for_lead');
         INSERT INTO lead_queue VALUES (NULL, 'ev-live-pend', 'github_pr', 'github_pr:99', 'Live pending', '{}', 'pending', 2000, NULL);",
    )
    .unwrap();
    drop(conn);

    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(snap["events"].as_array().unwrap().len(), 25);
    assert_eq!(snap["events_total"], 25);
    assert_eq!(snap["pending_total"], 1);
    assert_eq!(snap["items_total"], 0);
}

#[tokio::test]
async fn flow_sqlite_uses_covering_decision_index_and_handles_boundary_and_delayed_followup() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    // 1. Verify SQLite actually chooses COVERING INDEX idx_events_lead_decisions for the exact Rust filter.
    let filter = super::db_sent::lead_decision_sql_filter();
    let plan: String = conn
        .query_row(
            &format!(
                "EXPLAIN QUERY PLAN \
                 SELECT rowid, event_key, item_key, received_unix_secs, disposition FROM events \
                 WHERE received_unix_secs >= 0 AND {filter} \
                 ORDER BY received_unix_secs DESC, rowid DESC LIMIT 2001"
            ),
            [],
            |r| r.get::<_, String>(3),
        )
        .unwrap();
    assert!(
        plan.contains("COVERING INDEX idx_events_lead_decisions"),
        "expected covering partial index plan, got: {plan}"
    );

    // 2. Scan-cap boundary (501 delivered rows total): A@1 drops off, B created@2 delivered@5 stays at row 500, skip@3 stays paired to A.
    conn.execute_batch(
        "INSERT INTO lead_queue VALUES (1, 'ev-a', 'github_pr', 'github_pr:1', 'Head A', '{}', 'delivered', 1, 1);
         INSERT INTO lead_queue VALUES (2, 'ev-b', 'github_pr', 'github_pr:1', 'Head B', '{}', 'delivered', 2, 5);
         INSERT INTO events VALUES ('lead_skip:github_pr:1@3', NULL, 'github_pr', 3, 'lead_skipped: dup');",
    )
    .unwrap();

    for i in 0..497 {
        let id = 3 + i;
        let ts = 10 + i;
        conn.execute(
            "INSERT INTO lead_queue VALUES (?1, ?2, 'github_pr', ?3, 'Unrelated', '{}', 'delivered', ?4, ?4)",
            rusqlite::params![id, format!("ev-u-{i}"), format!("github_pr:u{i}"), ts],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO events VALUES (?1, NULL, 'github_pr', ?2, 'lead_skipped: done')",
            rusqlite::params![format!("lead_skip:github_pr:u{i}@{ts}"), ts],
        )
        .unwrap();
    }

    // 3. Delayed followup_chat on an untracked session (>2s between save_thread and lead_followup event) does not resolve a later delivery.
    conn.execute_batch(
        "INSERT INTO lead_queue VALUES (600, 'ev-fu-1', 'slack_mention', 'slack_mention:C9:1', 'FU 1', '{}', 'delivered', 900, 900);
         INSERT INTO lead_queue VALUES (601, 'ev-fu-2', 'slack_mention', 'slack_mention:C9:1', 'FU 2', '{}', 'delivered', 901, 907);
         INSERT INTO threads (item_key, source, status, created_unix_secs, swarm_session_id, chat_title)
         VALUES ('slack_mention:C9:1', 'slack_mention', 'open', 902, 'sess1234-full', 'FU chat');
         INSERT INTO events VALUES ('lead_followup:slack_mention:C9:1:sess1234@906', 'slack_mention:C9:1', 'slack_mention', 906, 'lead_followup');",
    )
    .unwrap();
    drop(conn);

    let snap = super::read(State(fixture.app.clone())).await.unwrap().0;
    assert_eq!(snap["sent_capped"], true);

    let sent_keys: Vec<&str> = snap["sent_events"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|e| e["event_key"].as_str())
        .collect();
    assert!(
        sent_keys.contains(&"ev-b"),
        "B must stay unresolved across 500-row cap, got {sent_keys:?}"
    );
    assert!(
        sent_keys.contains(&"ev-fu-2"),
        "second follow-up handoff must stay unresolved after delayed thread save, got {sent_keys:?}"
    );
    assert!(!sent_keys.contains(&"ev-fu-1"));
}

#[tokio::test]
async fn flow_later_lead_decision_supersedes_earlier_unanswered_deliveries_for_same_item() {
    let fixture = Fixture::new();
    let dir = super::bridge_dir(&fixture.app);
    std::fs::create_dir_all(&dir).unwrap();

    let conn = Connection::open(dir.join("state.sqlite")).unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    // Exact PR #2519 timeline: head1 delivered with no decision, head2 spawned, head3 followed up.
    // Plus PR #2520 busy-Lead race: head1 delivered at 200, head2 queued at 201 and delivered at 215
    // AFTER Lead skipped head1 at 210 — head2 must stay unresolved.
    conn.execute_batch(
        "INSERT INTO lead_queue VALUES
            (1, 'github_pr:2519:head1', 'github_pr', 'github_pr:2519', 'PR #2519 h1', '{}', 'delivered', 100, 100),
            (2, 'github_pr:2519:head2', 'github_pr', 'github_pr:2519', 'PR #2519 h2', '{}', 'delivered', 200, 200),
            (3, 'github_pr:2519:head3', 'github_pr', 'github_pr:2519', 'PR #2519 h3', '{}', 'delivered', 300, 300),
            (4, 'github_pr:2520:head1', 'github_pr', 'github_pr:2520', 'PR #2520 h1', '{}', 'delivered', 200, 200),
            (5, 'github_pr:2520:head2', 'github_pr', 'github_pr:2520', 'PR #2520 h2', '{}', 'delivered', 201, 215);
         INSERT INTO threads (item_key, source, status, created_unix_secs, replied_unix_secs, swarm_start_id, swarm_session_id, chat_title) VALUES
            ('github_pr:2519', 'github_pr', 'replied', 310, 350, 'start-2519', 'sess2519-full', 'PR #2519');
         INSERT INTO events VALUES
            ('github_pr:2519:head1', NULL, 'github_pr', 100, 'queued_for_lead'),
            ('github_pr:2519:head2', NULL, 'github_pr', 200, 'queued_for_lead'),
            ('lead_spawn:github_pr:2519:start-2519', 'github_pr:2519', 'github_pr', 210, 'lead_spawned'),
            ('github_pr:2519:head3', NULL, 'github_pr', 300, 'queued_for_lead'),
            ('lead_followup:github_pr:2519:sess2519@310', 'github_pr:2519', 'github_pr', 310, 'lead_followup'),
            ('lead_skip:github_pr:2520@210', NULL, 'github_pr', 210, 'lead_skipped: dup');",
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
}
