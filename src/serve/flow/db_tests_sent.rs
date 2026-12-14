use super::tests::FLOW_SCHEMA;
use crate::serve::test_support::Fixture;
use crate::serve::*;
use rusqlite::Connection;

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

#[test]
fn flow_sent_respects_same_second_rowid_order_effective_delivery_boundary_and_stale_grace() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    // 1. Same-second tie order: A@99 -> skip@100 (earlier rowid) -> B@100 (later rowid) keeps B unresolved;
    //    interleaved h1 -> skip1 -> h2 -> skip2 within second 200 pairs 1-to-1 cleanly.
    conn.execute_batch(
        "INSERT INTO events VALUES
            ('ev-tie-a', NULL, 'github_pr', 99, 'queued_for_lead'),
            ('lead_skip:github_pr:80@100', NULL, 'github_pr', 100, 'lead_skipped: a-only'),
            ('ev-tie-b', NULL, 'github_pr', 100, 'queued_for_lead'),
            ('ev-int-1', NULL, 'github_pr', 200, 'queued_for_lead'),
            ('lead_skip:github_pr:81@2001', NULL, 'github_pr', 200, 'lead_skipped: one'),
            ('ev-int-2', NULL, 'github_pr', 200, 'queued_for_lead'),
            ('lead_skip:github_pr:81@2002', NULL, 'github_pr', 200, 'lead_skipped: two');
         INSERT INTO lead_queue VALUES
            (1, 'ev-tie-a', 'github_pr', 'github_pr:80', 'Tie A', '{}', 'delivered', 99, 99),
            (2, 'ev-tie-b', 'github_pr', 'github_pr:80', 'Tie B', '{}', 'delivered', 100, 100),
            (3, 'ev-int-1', 'github_pr', 'github_pr:81', 'Int 1', '{}', 'delivered', 200, 200),
            (4, 'ev-int-2', 'github_pr', 'github_pr:81', 'Int 2', '{}', 'delivered', 200, 200);",
    )
    .unwrap();

    // 2. Stale grace boundary at 30s: fresh@971 (29s old at now=1000) is not stale; old@970 (30s old) is stale.
    conn.execute_batch(
        "INSERT INTO lead_queue VALUES
            (5, 'ev-grace-fresh', 'github_pr', 'github_pr:82', 'Fresh', '{}', 'delivered', 971, 971),
            (6, 'ev-grace-stale', 'github_pr', 'github_pr:83', 'Stale', '{}', 'delivered', 970, 970);",
    )
    .unwrap();

    let res = super::db_sent::read_sent_events(&conn, 1000).unwrap();
    assert!(res.unresolved_keys.contains("ev-tie-b"));
    assert!(!res.unresolved_keys.contains("ev-tie-a"));
    assert!(!res.unresolved_keys.contains("ev-int-1"));
    assert!(!res.unresolved_keys.contains("ev-int-2"));

    assert_eq!(
        res.matched_handoffs["lead_skip:github_pr:80@100"].intake_keys,
        vec!["ev-tie-a"]
    );
    assert_eq!(
        res.matched_handoffs["lead_skip:github_pr:81@2001"].intake_keys,
        vec!["ev-int-1"]
    );
    assert_eq!(
        res.matched_handoffs["lead_skip:github_pr:81@2002"].intake_keys,
        vec!["ev-int-2"]
    );

    // Three unresolved rows: ev-tie-b (delivered 100, stale), ev-grace-stale (delivered 970, stale), ev-grace-fresh (971, not stale).
    assert_eq!(res.sent_total, 3);
    assert_eq!(res.sent_stale_total, 2);

    let fresh_row = res
        .sent_events
        .iter()
        .find(|r| r["event_key"] == "ev-grace-fresh")
        .unwrap();
    let stale_row = res
        .sent_events
        .iter()
        .find(|r| r["event_key"] == "ev-grace-stale")
        .unwrap();
    assert_eq!(fresh_row["stale"], false);
    assert_eq!(stale_row["stale"], true);
}

#[test]
fn flow_boundary_backfill_filters_dropped_handoffs_by_effective_delivery_time() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(FLOW_SCHEMA).unwrap();

    // Old head delivered@0 skipped@2; dropped A created@1 delivered@3; in-window B created@4 delivered@6; skip@5.
    conn.execute_batch(
        "INSERT INTO lead_queue VALUES
            (1, 'ev-old', 'github_pr', 'github_pr:90', 'Old', '{}', 'delivered', 0, 0),
            (2, 'ev-a', 'github_pr', 'github_pr:90', 'Head A', '{}', 'delivered', 1, 3),
            (3, 'ev-b', 'github_pr', 'github_pr:90', 'Head B', '{}', 'delivered', 4, 6);
         INSERT INTO events VALUES
            ('lead_skip:github_pr:90@2', NULL, 'github_pr', 2, 'lead_skipped: old'),
            ('lead_skip:github_pr:90@5', NULL, 'github_pr', 5, 'lead_skipped: head-a');",
    )
    .unwrap();

    for i in 0..499 {
        let id = 4 + i;
        let ts = 10 + i;
        conn.execute(
            "INSERT INTO lead_queue VALUES (?1, ?2, 'github_pr', ?3, 'Other', '{}', 'delivered', ?4, ?4)",
            rusqlite::params![id, format!("ev-fill-{i}"), format!("github_pr:f{i}"), ts],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO events VALUES (?1, NULL, 'github_pr', ?2, 'lead_skipped: done')",
            rusqlite::params![format!("lead_skip:github_pr:f{i}@{ts}"), ts],
        )
        .unwrap();
    }

    let res = super::db_sent::read_sent_events(&conn, 1000).unwrap();
    assert!(res.sent_capped);
    assert!(res.unresolved_keys.contains("ev-b"));
    assert_eq!(
        res.matched_handoffs["lead_skip:github_pr:90@5"].intake_keys,
        vec!["ev-a"]
    );
}
