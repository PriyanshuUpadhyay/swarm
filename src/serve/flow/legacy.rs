//! Read-only recovery for the old helper while an upgrade is blocked.

use rusqlite::Connection;
use serde_json::{Value, json};
use std::collections::HashMap;

const LEGACY_PAGE_SIZE: i64 = 500;
const THREAD_SYNC_WINDOW_SECS: u64 = 2;

struct Decision {
    latest: Option<i64>,
    thread_created: Option<i64>,
    start_id: Option<String>,
    session_prefix: Option<String>,
}

fn apply_legacy_decision(
    page: &mut HashMap<String, Decision>,
    row: &rusqlite::Row<'_>,
) -> rusqlite::Result<()> {
    let ts: i64 = row.get(0)?;
    let event: String = row.get(1)?;
    let tracked: Option<String> = row.get(2)?;
    let disposition: String = row.get(3)?;

    // Skip and DM events have no thread FK. A follow-up's FK identifies the target
    // chat, not the trigger. Older skip and follow-up keys omitted the @ns suffix.
    let stamped = event
        .rsplit_once('@')
        .filter(|(_, ns)| !ns.is_empty() && ns.bytes().all(|b| b.is_ascii_digit()))
        .map(|(key, _)| key);
    let key = stamped.unwrap_or(&event);
    let followup = key
        .strip_prefix("lead_followup:")
        .and_then(|s| s.rsplit_once(':'));
    let trigger = key
        .strip_prefix("lead_skip:")
        .or_else(|| stamped.and_then(|s| s.strip_prefix("lead_notify_dm:")))
        .or_else(|| followup.map(|(item, _)| item))
        .or(tracked.as_deref());

    if let Some(h) = trigger.and_then(|item| page.get_mut(item)) {
        h.latest = Some(h.latest.map_or(ts, |old| old.max(ts)));
    }

    if !matches!(
        disposition.as_str(),
        "lead_spawned" | "lead_followup" | "review_chat_starting"
    ) {
        return Ok(());
    }

    // A thread saved by this action is not an independent decision on a later handoff.
    let spawn = key
        .strip_prefix("lead_spawn:")
        .and_then(|s| s.rsplit_once(':'));
    let target = tracked.as_deref().or(trigger);

    for item in [trigger, tracked.as_deref()].into_iter().flatten() {
        if let Some(h) = page.get_mut(item)
            && let Some(saved) = h.thread_created
            && (saved.abs_diff(ts) <= THREAD_SYNC_WINDOW_SECS
                || spawn.is_some_and(|(k, id)| k == item && h.start_id.as_deref() == Some(id))
                || (target == Some(item)
                    && followup.is_some_and(|(_, id)| h.session_prefix.as_deref() == Some(id))))
        {
            h.thread_created = None;
        }
    }

    Ok(())
}

/// The caller can request an extra result to detect truncation. Scan past resolved pages so
/// an old unresolved delivery cannot disappear from the recovery command.
pub(super) fn unresolved(db: &Connection, limit: usize) -> rusqlite::Result<Vec<Value>> {
    if !db.table_exists(None, "lead_queue")? {
        return Ok(Vec::new());
    }

    let mut queue = db.prepare(
        "SELECT q.id, q.item_key, q.created_unix_secs, q.delivered_unix_secs,
                q.event_key, q.source, q.title, t.created_unix_secs, t.swarm_start_id,
                substr(t.swarm_session_id, 1, 8)
         FROM lead_queue q
         LEFT JOIN threads t ON t.item_key = q.item_key AND t.status != 'seeded'
         WHERE q.status = 'delivered' AND q.id > ?1 ORDER BY q.id LIMIT ?2",
    )?;
    let mut decisions = db.prepare(
        "SELECT received_unix_secs, event_key, item_key, disposition FROM events
         WHERE received_unix_secs >= ?1 AND (
           disposition IN ('lead_spawned', 'lead_followup', 'lead_notified_dm', 'review_chat_starting')
           OR (disposition >= 'lead_skipped:' AND disposition < 'lead_skipped;'))
         ORDER BY received_unix_secs",
    )?;

    let mut after = 0;
    let mut unresolved = Vec::new();
    loop {
        let mut page = HashMap::new();
        let mut requests = Vec::new();
        let mut since = i64::MAX;
        let mut rows = queue.query([after, LEGACY_PAGE_SIZE])?;
        while let Some(row) = rows.next()? {
            after = row.get(0)?;
            let item: String = row.get(1)?;
            let created: i64 = row.get(2)?;
            let delivered: Option<i64> = row.get(3)?;
            since = since.min(created);

            page.entry(item.clone()).or_insert(Decision {
                latest: None,
                thread_created: row.get(7)?,
                start_id: row.get(8)?,
                session_prefix: row.get(9)?,
            });

            let event = json!({
                "item_key": item,
                "event_key": row.get::<_, String>(4)?,
                "source": row.get::<_, String>(5)?,
                "title": row.get::<_, Option<String>>(6)?,
                "status": "delivered",
                "created_unix_secs": created,
                "delivered_unix_secs": delivered,
            });
            requests.push((item, delivered.unwrap_or(created), event));
        }

        if requests.is_empty() {
            return Ok(unresolved);
        }

        let mut events = decisions.query([since])?;
        while let Some(row) = events.next()? {
            apply_legacy_decision(&mut page, row)?;
        }

        // Intake rowids do not order delivery. A decision or independent
        // thread in the same second can predate this delivery.
        for (item, delivered, event) in requests {
            let h = &page[&item];
            if h.latest
                .max(h.thread_created)
                .is_none_or(|ts| ts <= delivered)
            {
                unresolved.push(event);

                if unresolved.len() >= limit {
                    return Ok(unresolved);
                }
            }
        }
    }
}

#[cfg(test)]
#[test]
fn recovery_finds_each_unresolved_delivery_after_a_page_of_decided_work() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(super::tests::FLOW_SCHEMA).unwrap();
    db.execute_batch(
        "CREATE TABLE lead_queue AS
         WITH RECURSIVE ids(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM ids WHERE n < 502)
         SELECT n AS id, 'linear:X' AS item_key, 10 AS created_unix_secs,
                CASE WHEN n <= 500 THEN 10 ELSE 11 END AS delivered_unix_secs,
                'event:' || n AS event_key, 'linear' AS source, 'Task' AS title, 'delivered' AS status
         FROM ids;
         INSERT INTO events VALUES ('lead_skip:linear:X@123', NULL, 'linear', 11, 'lead_skipped: prior');",
    )
    .unwrap();

    let rows = unresolved(&db, 50).unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["event_key"], "event:501");
    assert_eq!(rows[1]["event_key"], "event:502");
}
