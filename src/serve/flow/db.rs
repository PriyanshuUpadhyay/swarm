//! SQLite read projection for `/api/flow`: threads, live/sent Lead queue, and recent events.

use rusqlite::{Connection, OpenFlags, params_from_iter};
use serde_json::{Value, json};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

const LIVE_QUEUE_STATUSES: &str = "'pending', 'starting'";
const NON_SEEDED_THREADS: &str = "status != 'seeded'";
const PAGE_LIMIT: usize = 50;
const EVENTS_LIMIT: usize = 100;
// Bounds delivered-handoff, resolution-event, and fallback-title scans per poll where tables are append-only.
const SENT_SCAN_LIMIT: usize = 500;
const RESOLUTION_SCAN_LIMIT: usize = 2000;
const THREAD_SYNC_WINDOW_SECS: i64 = 2;
const LEAD_SKIP_PREFIX: &str = "lead_skip:";
const LEAD_NOTIFY_PREFIX: &str = "lead_notify_dm:";
const LEAD_FOLLOWUP_PREFIX: &str = "lead_followup:";

type QueueTitles = HashMap<String, Vec<(i64, String, bool)>>;

fn events_visible_filter() -> String {
    format!(
        "LEFT JOIN lead_queue q ON q.event_key = e.event_key \
         WHERE q.status IS NULL OR q.status NOT IN ({LIVE_QUEUE_STATUSES})"
    )
}

#[derive(Default)]
pub(super) struct FlowDbState {
    pub(super) items: Vec<Value>,
    pub(super) items_total: i64,
    pub(super) pending_events: Vec<Value>,
    pub(super) pending_total: i64,
    pub(super) sent_events: Vec<Value>,
    pub(super) sent_total: i64,
    pub(super) events: Vec<Value>,
    pub(super) events_total: i64,
    pub(super) lead_session_id: Option<String>,
    pub(super) waiting_total: i64,
}

enum QueueTime {
    Pending,
    Delivered(Option<i64>),
}

struct SentCandidate {
    id: i64,
    event_key: String,
    item_key: String,
    source: String,
    title: String,
    status: String,
    created_unix_secs: i64,
    delivered_unix_secs: Option<i64>,
}

fn db_err(step: &str) -> impl FnOnce(rusqlite::Error) -> String + '_ {
    move |e| format!("Could not {step}: {e}")
}

pub(super) fn read_sqlite(db_path: &Path) -> Result<FlowDbState, String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = match Connection::open_with_flags(db_path, flags) {
        Ok(conn) => conn,
        Err(_) if !db_path.exists() => return Ok(FlowDbState::default()),
        Err(err) => return Err(format!("Could not open Flow database: {err}")),
    };

    let _ = conn.busy_timeout(Duration::from_millis(500));
    let tx = conn
        .unchecked_transaction()
        .map_err(db_err("start Flow read transaction"))?;
    let has_queue = tx
        .table_exists(None, "lead_queue")
        .map_err(db_err("inspect Flow schema"))?;
    let (items, items_total) = read_threads(&tx).map_err(db_err("read Flow threads"))?;

    let (pending_events, pending_total) = if has_queue {
        read_pending_events(&tx).map_err(db_err("read Flow lead queue"))?
    } else {
        (Vec::new(), 0)
    };

    let (sent_events, sent_total, unresolved_sent_keys) = if has_queue {
        read_sent_events(&tx).map_err(db_err("read Flow sent events"))?
    } else {
        (Vec::new(), 0, HashSet::new())
    };

    let (events, events_total) =
        read_events(&tx, has_queue, &unresolved_sent_keys).map_err(db_err("read Flow events"))?;
    let lead_session_id = read_meta(&tx, "lead_session_id");
    let waiting_total = tx
        .query_row(
            "SELECT COUNT(*) FROM threads WHERE status = 'waiting'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0);

    Ok(FlowDbState {
        items,
        items_total,
        pending_events,
        pending_total,
        sent_events,
        sent_total,
        events,
        events_total,
        lead_session_id,
        waiting_total,
    })
}

fn read_meta(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
        row.get::<_, String>(0)
    })
    .ok()
    .filter(|val| !val.trim().is_empty())
}

fn read_threads(conn: &Connection) -> rusqlite::Result<(Vec<Value>, i64)> {
    let total = conn.query_row(
        &format!("SELECT COUNT(*) FROM threads WHERE {NON_SEEDED_THREADS}"),
        [],
        |row| row.get::<_, i64>(0),
    )?;

    let mut stmt = conn.prepare(&format!(
        "SELECT item_key, source, status, chat_title, swarm_session_id, swarm_workspace, \
         swarm_role, source_url, draft_pr_url, created_unix_secs, replied_unix_secs \
         FROM threads WHERE {NON_SEEDED_THREADS} \
         ORDER BY (status = 'waiting') DESC, created_unix_secs DESC LIMIT {PAGE_LIMIT}"
    ))?;

    let rows = stmt.query_map([], |row| {
        Ok(json!({
            "item_key": row.get::<_, String>(0)?,
            "source": row.get::<_, String>(1)?,
            "status": row.get::<_, String>(2)?,
            "title": row.get::<_, Option<String>>(3)?,
            "swarm_session_id": row.get::<_, Option<String>>(4)?,
            "swarm_workspace": row.get::<_, Option<String>>(5)?,
            "swarm_role": row.get::<_, Option<String>>(6)?,
            "source_url": row.get::<_, Option<String>>(7)?,
            "draft_pr_url": row.get::<_, Option<String>>(8)?,
            "created_unix_secs": row.get::<_, i64>(9)?,
            "replied_unix_secs": row.get::<_, Option<i64>>(10)?,
        }))
    })?;

    Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
}

fn strip_at_suffix(s: &str) -> Option<&str> {
    let (head, tail) = s.rsplit_once('@')?;
    (!head.is_empty() && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()))
        .then_some(head)
}

fn parse_decision_item_key(event_key: &str) -> Option<&str> {
    if let Some(rest) = event_key.strip_prefix(LEAD_SKIP_PREFIX) {
        let key = strip_at_suffix(rest).unwrap_or(rest);
        return (!key.is_empty()).then_some(key);
    }

    if let Some(rest) = event_key.strip_prefix(LEAD_NOTIFY_PREFIX) {
        return strip_at_suffix(rest);
    }

    if let Some(rest) = event_key.strip_prefix(LEAD_FOLLOWUP_PREFIX) {
        // Both legacy `<key>:<sess8>` and current `<key>:<sess8>@<ns>` keep `<key>` before the last `:`.
        let (key, _sess) = rest.rsplit_once(':')?;
        return (!key.is_empty()).then_some(key);
    }

    None
}

fn is_thread_creating_decision(disposition: &str) -> bool {
    matches!(
        disposition,
        "lead_spawned" | "lead_followup" | "review_chat_starting"
    )
}

fn is_lead_decision(disposition: &str) -> bool {
    is_thread_creating_decision(disposition)
        || disposition == "lead_notified_dm"
        || disposition.starts_with("lead_skipped:")
}

fn queue_row_json(
    event_key: &str,
    item_key: &str,
    source: &str,
    title: &str,
    status: &str,
    created: i64,
    time: QueueTime,
) -> Value {
    let mut val = json!({
        "event_key": event_key, "item_key": item_key, "source": source,
        "title": title, "status": status, "created_unix_secs": created,
    });
    if let QueueTime::Delivered(ts) = time {
        val["delivered_unix_secs"] = json!(ts);
    }
    val
}

fn read_pending_events(conn: &Connection) -> rusqlite::Result<(Vec<Value>, i64)> {
    let total = conn.query_row(
        &format!("SELECT COUNT(*) FROM lead_queue WHERE status IN ({LIVE_QUEUE_STATUSES})"),
        [],
        |r| r.get::<_, i64>(0),
    )?;
    let mut stmt = conn.prepare(&format!(
        "SELECT event_key, item_key, source, title, status, created_unix_secs \
         FROM lead_queue WHERE status IN ({LIVE_QUEUE_STATUSES}) \
         ORDER BY created_unix_secs ASC, id ASC LIMIT {PAGE_LIMIT}"
    ))?;

    let rows = stmt.query_map([], |r| {
        Ok(queue_row_json(
            &r.get::<_, String>(0)?,
            &r.get::<_, String>(1)?,
            &r.get::<_, String>(2)?,
            &r.get::<_, String>(3)?,
            &r.get::<_, String>(4)?,
            r.get(5)?,
            QueueTime::Pending,
        ))
    })?;

    Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
}

fn has_nearby_ts(list: Option<&Vec<i64>>, ts: i64) -> bool {
    list.is_some_and(|vals| {
        vals.iter()
            .any(|&v| (v - ts).abs() <= THREAD_SYNC_WINDOW_SECS)
    })
}

fn push_ts(map: &mut HashMap<String, Vec<i64>>, key: String, ts: i64) {
    map.entry(key).or_default().push(ts);
}

fn read_resolution_events(
    conn: &Connection,
    since_unix_secs: i64,
) -> rusqlite::Result<HashMap<String, Vec<i64>>> {
    let mut resolved: HashMap<String, Vec<i64>> = HashMap::new();
    let mut thread_decisions: HashMap<String, Vec<i64>> = HashMap::new();

    // Filter Lead decisions in SQL and cap rows by RESOLUTION_SCAN_LIMIT so per-poll work stays bounded.
    let mut ev_stmt = conn.prepare(
        "SELECT event_key, item_key, received_unix_secs, disposition FROM events \
         WHERE received_unix_secs >= ?1 \
           AND (disposition IN ('lead_spawned', 'lead_followup', 'lead_notified_dm', 'review_chat_starting') \
                OR disposition LIKE 'lead_skipped:%') \
         ORDER BY received_unix_secs DESC, rowid DESC LIMIT ?2",
    )?;

    let ev_rows = ev_stmt.query_map(
        rusqlite::params![since_unix_secs, RESOLUTION_SCAN_LIMIT as i64],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
            ))
        },
    )?;

    for row in ev_rows {
        let (event_key, item_key, ts, disposition) = row?;
        if !is_lead_decision(&disposition) {
            continue;
        }

        let creates_thread = is_thread_creating_decision(&disposition);
        if let Some(trigger_key) = parse_decision_item_key(&event_key) {
            push_ts(&mut resolved, trigger_key.to_owned(), ts);
            if creates_thread {
                push_ts(&mut thread_decisions, trigger_key.to_owned(), ts);
                if let Some(tracked) = item_key.as_deref().filter(|ik| *ik != trigger_key) {
                    push_ts(&mut thread_decisions, tracked.to_owned(), ts);
                }
            }
        } else if let Some(key) = item_key {
            if creates_thread {
                push_ts(&mut thread_decisions, key.clone(), ts);
            }
            push_ts(&mut resolved, key, ts);
        }
    }

    let mut thread_stmt = conn.prepare(&format!(
        "SELECT item_key, created_unix_secs FROM threads \
         WHERE {NON_SEEDED_THREADS} AND created_unix_secs >= ?1 \
         ORDER BY created_unix_secs DESC LIMIT ?2"
    ))?;

    let thread_rows = thread_stmt.query_map(
        rusqlite::params![since_unix_secs, RESOLUTION_SCAN_LIMIT as i64],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
    )?;

    for row in thread_rows {
        let (key, ts) = row?;
        // Only dedupe threads against thread-creating decisions so a nearby skip/DM never hides an independent thread.
        if !has_nearby_ts(thread_decisions.get(&key), ts) {
            push_ts(&mut resolved, key, ts);
        }
    }

    for vals in resolved.values_mut() {
        vals.sort_unstable();
    }

    Ok(resolved)
}

fn read_sent_events(conn: &Connection) -> rusqlite::Result<(Vec<Value>, i64, HashSet<String>)> {
    // Cap scan to the newest SENT_SCAN_LIMIT delivered rows via idx_lead_queue_status_id(status, id).
    let mut stmt = conn.prepare(
        "SELECT id, event_key, item_key, source, title, status, created_unix_secs, delivered_unix_secs \
         FROM lead_queue WHERE status = 'delivered' ORDER BY id DESC LIMIT ?1",
    )?;

    let mut candidates = stmt
        .query_map([SENT_SCAN_LIMIT as i64], |row| {
            Ok(SentCandidate {
                id: row.get(0)?,
                event_key: row.get(1)?,
                item_key: row.get(2)?,
                source: row.get(3)?,
                title: row.get(4)?,
                status: row.get(5)?,
                created_unix_secs: row.get(6)?,
                delivered_unix_secs: row.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    if candidates.is_empty() {
        return Ok((Vec::new(), 0, HashSet::new()));
    }

    candidates.sort_by_key(|c| (c.created_unix_secs, c.id));
    let min_created = candidates[0].created_unix_secs;
    let resolved = read_resolution_events(conn, min_created)?;

    // Match each Lead decision 1-to-1 to the earliest unresolved handoff on that key so one skip cannot clear a newer head.
    let mut cursors: HashMap<&str, usize> = HashMap::new();
    let mut unresolved = Vec::new();

    for c in candidates {
        if let Some((key, times)) = resolved.get_key_value(&c.item_key) {
            let idx = cursors.entry(key.as_str()).or_insert(0);
            while *idx < times.len() && times[*idx] < c.created_unix_secs {
                *idx += 1;
            }

            if *idx < times.len() {
                *idx += 1;
                continue;
            }
        }
        unresolved.push(c);
    }

    unresolved.sort_by(|a, b| {
        let a_ts = a.delivered_unix_secs.unwrap_or(a.created_unix_secs);
        let b_ts = b.delivered_unix_secs.unwrap_or(b.created_unix_secs);
        b_ts.cmp(&a_ts).then_with(|| b.id.cmp(&a.id))
    });

    let total = unresolved.len() as i64;
    let unresolved_keys: HashSet<String> = unresolved.iter().map(|c| c.event_key.clone()).collect();

    let sent = unresolved
        .into_iter()
        .take(PAGE_LIMIT)
        .map(|c| {
            queue_row_json(
                &c.event_key,
                &c.item_key,
                &c.source,
                &c.title,
                &c.status,
                c.created_unix_secs,
                QueueTime::Delivered(c.delivered_unix_secs),
            )
        })
        .collect();

    Ok((sent, total, unresolved_keys))
}

fn read_queue_titles(
    conn: &Connection,
    keys: &[String],
    unresolved_sent_keys: &HashSet<String>,
) -> rusqlite::Result<QueueTitles> {
    let unique: BTreeSet<&str> = keys.iter().map(String::as_str).collect();
    let mut titles: QueueTitles = HashMap::new();
    if unique.is_empty() {
        return Ok(titles);
    }

    // Reverse PK scan capped to SENT_SCAN_LIMIT avoids full lead_queue scans while covering recent handoffs.
    let placeholders = vec!["?"; unique.len()].join(", ");
    let sql = format!(
        "SELECT event_key, item_key, created_unix_secs, title \
         FROM (SELECT event_key, item_key, created_unix_secs, id, title FROM lead_queue ORDER BY id DESC LIMIT {SENT_SCAN_LIMIT}) \
         WHERE item_key IN ({placeholders}) ORDER BY created_unix_secs ASC, id ASC"
    );

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params_from_iter(unique.iter().copied()), |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, String>(1)?,
            row.get::<_, i64>(2)?,
            row.get::<_, String>(3)?,
        ))
    })?;

    for row in rows {
        let (event_key, key, created, title) = row?;
        // Never borrow titles from still-unresolved handoffs that have not yet been decided.
        if !unresolved_sent_keys.contains(&event_key) && !title.trim().is_empty() {
            titles.entry(key).or_default().push((created, title, false));
        }
    }

    Ok(titles)
}

fn take_title_for_decision(
    titles: &mut QueueTitles,
    key: &str,
    received_unix_secs: i64,
) -> Option<String> {
    let list = titles.get_mut(key)?;

    // Called newest-first over events with unresolved handoffs excluded: taking the latest untaken resolved
    // handoff <= received pairs consecutive decisions 1-to-1 chronologically and skips aged-out older heads.
    if let Some((_, title, taken)) = list
        .iter_mut()
        .rev()
        .find(|(created, _, taken)| !*taken && *created <= received_unix_secs)
    {
        *taken = true;
        return Some(title.clone());
    }

    if let Some((_, title, taken)) = list.iter_mut().rev().find(|(_, _, taken)| !*taken) {
        *taken = true;
        return Some(title.clone());
    }

    list.iter()
        .rev()
        .find(|(created, _, _)| *created <= received_unix_secs)
        .or_else(|| list.first())
        .map(|(_, title, _)| title.clone())
}

fn events_query_sql(has_queue: bool) -> String {
    if !has_queue {
        return format!(
            "SELECT event_key, item_key, source, received_unix_secs, disposition, NULL \
             FROM events ORDER BY received_unix_secs DESC, rowid DESC LIMIT {EVENTS_LIMIT}"
        );
    }

    let filter = events_visible_filter();
    // Live pending/starting rows belong in pending_events, so exclude them before the limit and
    // project terminal lead_queue statuses onto stale intake dispositions in events.
    format!(
        "SELECT e.event_key, COALESCE(e.item_key, q.item_key), e.source, e.received_unix_secs, \
                CASE q.status \
                  WHEN 'delivered' THEN 'sent_to_lead' \
                  WHEN 'failed' THEN 'lead_failed' \
                  ELSE e.disposition \
                END, \
                q.title \
         FROM events e {filter} \
         ORDER BY e.received_unix_secs DESC, e.rowid DESC LIMIT {EVENTS_LIMIT}"
    )
}

fn read_events(
    conn: &Connection,
    has_queue: bool,
    unresolved_sent_keys: &HashSet<String>,
) -> rusqlite::Result<(Vec<Value>, i64)> {
    // Subtract only live pending/starting rows (indexed via idx_lead_queue_status_id) instead of probing lead_queue per event.
    let total_sql = if has_queue {
        format!(
            "SELECT (SELECT COUNT(*) FROM events) - \
             (SELECT COUNT(*) FROM lead_queue q JOIN events e ON e.event_key = q.event_key \
              WHERE q.status IN ({LIVE_QUEUE_STATUSES}))"
        )
    } else {
        "SELECT COUNT(*) FROM events".to_owned()
    };

    let total = conn.query_row(&total_sql, [], |row| row.get::<_, i64>(0))?;
    let sql = events_query_sql(has_queue);

    let mut stmt = conn.prepare(&sql)?;
    let raw = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, Option<String>>(5)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let missing_keys: Vec<String> = raw
        .iter()
        .filter(|r| r.5.is_none())
        .filter_map(|r| {
            parse_decision_item_key(&r.0)
                .map(str::to_owned)
                .or_else(|| r.1.clone())
        })
        .collect();

    let mut fallback_titles = if has_queue && !missing_keys.is_empty() {
        read_queue_titles(conn, &missing_keys, unresolved_sent_keys)?
    } else {
        HashMap::new()
    };

    let events = raw
        .into_iter()
        .map(
            |(event_key, db_item_key, source, received, disposition, title)| {
                let parsed = parse_decision_item_key(&event_key).map(str::to_owned);
                let item_key = db_item_key.or_else(|| parsed.clone());
                let trigger_key = parsed.or_else(|| item_key.clone());
                let resolved_title = title.or_else(|| {
                    trigger_key
                        .as_deref()
                        .and_then(|k| take_title_for_decision(&mut fallback_titles, k, received))
                });

                json!({
                    "event_key": event_key,
                    "item_key": item_key,
                    "trigger_key": trigger_key,
                    "source": source,
                    "received_unix_secs": received,
                    "disposition": disposition,
                    "title": resolved_title,
                })
            },
        )
        .collect();

    Ok((events, total))
}
