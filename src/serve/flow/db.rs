//! SQLite read projection for `/api/flow`: threads, live/sent Lead queue, and recent events.

use rusqlite::{Connection, OpenFlags};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::Duration;

const LIVE_QUEUE_STATUSES: &str = "'pending', 'starting'";
const NON_SEEDED_THREADS: &str = "status != 'seeded'";
const SEEDED_SESSION_SENTINEL: &str = "seeded";
const DELIVERY_PENDING_STATUSES: &[&str] = &["open", "waiting"];
const THREAD_DECISIONS: &[&str] = &["lead_spawned", "lead_followup", "review_chat_starting"];
const DIRECT_DECISIONS: &[&str] = &["lead_notified_dm"];
const LEAD_SKIP_DISPOSITION_PREFIX: &str = "lead_skipped:";
const PAGE_LIMIT: usize = 50;
const EVENTS_LIMIT: usize = 100;
// Bounds delivered-handoff and resolution-event scans per poll where tables are append-only.
const SENT_SCAN_LIMIT: usize = 500;
const RESOLUTION_SCAN_LIMIT: usize = 2000;
const THREAD_SYNC_WINDOW_SECS: i64 = 2;
const LEAD_SKIP_PREFIX: &str = "lead_skip:";
const LEAD_NOTIFY_PREFIX: &str = "lead_notify_dm:";
const LEAD_FOLLOWUP_PREFIX: &str = "lead_followup:";

type ResolutionEntry = (i64, i64, Option<String>);
type ResolutionMap = HashMap<String, Vec<ResolutionEntry>>;
type MatchedHandoffs = HashMap<String, (String, String)>;

#[derive(Default)]
pub(super) struct FlowDbState {
    pub(super) items: Vec<Value>,
    pub(super) items_total: i64,
    pub(super) pending_events: Vec<Value>,
    pub(super) pending_total: i64,
    pub(super) sent_events: Vec<Value>,
    pub(super) sent_total: i64,
    pub(super) sent_capped: bool,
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

#[derive(Default)]
struct SentReadResult {
    sent_events: Vec<Value>,
    sent_total: i64,
    sent_capped: bool,
    unresolved_keys: HashSet<String>,
    matched_handoffs: MatchedHandoffs,
}

fn db_err(step: &str, err: rusqlite::Error) -> String {
    format!("Could not {step}: {err}")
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
        .map_err(|e| db_err("start Flow read transaction", e))?;
    let has_queue = tx
        .table_exists(None, "lead_queue")
        .map_err(|e| db_err("inspect Flow schema", e))?;
    let (items, items_total) = read_threads(&tx).map_err(|e| db_err("read Flow threads", e))?;

    let (pending_events, pending_total) = if has_queue {
        read_pending_events(&tx).map_err(|e| db_err("read Flow lead queue", e))?
    } else {
        (Vec::new(), 0)
    };

    let sent_res = if has_queue {
        read_sent_events(&tx).map_err(|e| db_err("read Flow sent events", e))?
    } else {
        SentReadResult::default()
    };

    let (events, events_total) = read_events(
        &tx,
        has_queue,
        &sent_res.unresolved_keys,
        &sent_res.matched_handoffs,
    )
    .map_err(|e| db_err("read Flow events", e))?;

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
        sent_events: sent_res.sent_events,
        sent_total: sent_res.sent_total,
        sent_capped: sent_res.sent_capped,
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
        "SELECT item_key, source, status, chat_title, \
                NULLIF(swarm_session_id, '{SEEDED_SESSION_SENTINEL}'), \
                swarm_workspace, swarm_role, source_url, draft_pr_url, \
                created_unix_secs, replied_unix_secs \
         FROM threads WHERE {NON_SEEDED_THREADS} \
         ORDER BY (status = 'waiting') DESC, created_unix_secs DESC LIMIT {PAGE_LIMIT}"
    ))?;

    let rows = stmt.query_map([], |row| {
        let status: String = row.get(2)?;
        let delivery_pending = DELIVERY_PENDING_STATUSES.contains(&status.as_str());

        Ok(json!({
            "item_key": row.get::<_, String>(0)?,
            "source": row.get::<_, String>(1)?,
            "status": status,
            "delivery_pending": delivery_pending,
            "holding_worker_ids": [],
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
    THREAD_DECISIONS.contains(&disposition)
}

fn lead_decision_sql_filter() -> String {
    let exact = THREAD_DECISIONS
        .iter()
        .chain(DIRECT_DECISIONS)
        .map(|d| format!("'{d}'"))
        .collect::<Vec<_>>()
        .join(", ");

    format!("(disposition IN ({exact}) OR disposition LIKE '{LEAD_SKIP_DISPOSITION_PREFIX}%')")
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

fn push_resolution(
    map: &mut ResolutionMap,
    key: String,
    ts: i64,
    rowid: i64,
    decision_key: Option<String>,
) {
    map.entry(key).or_default().push((ts, rowid, decision_key));
}

fn read_resolution_events(
    conn: &Connection,
    since_unix_secs: i64,
) -> rusqlite::Result<(ResolutionMap, Option<i64>)> {
    let mut resolved = ResolutionMap::new();
    let mut thread_decisions: HashMap<String, Vec<i64>> = HashMap::new();
    let fetch_limit = (RESOLUTION_SCAN_LIMIT + 1) as i64;
    let mut cutoff_ts: Option<i64> = None;

    // Fetch RESOLUTION_SCAN_LIMIT + 1 so any truncation exposes its exact timestamp cutoff.
    let filter = lead_decision_sql_filter();
    let mut ev_stmt = conn.prepare(&format!(
        "SELECT rowid, event_key, item_key, received_unix_secs, disposition FROM events \
         WHERE received_unix_secs >= ?1 AND {filter} \
         ORDER BY received_unix_secs DESC, rowid DESC LIMIT ?2"
    ))?;

    let mut ev_rows = ev_stmt
        .query_map(rusqlite::params![since_unix_secs, fetch_limit], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    if ev_rows.len() > RESOLUTION_SCAN_LIMIT
        && let Some((_, _, _, ts, _)) = ev_rows.pop()
    {
        cutoff_ts = Some(cutoff_ts.map_or(ts, |cur| cur.max(ts)));
    }

    for (rowid, event_key, item_key, ts, disposition) in ev_rows {
        let creates_thread = is_thread_creating_decision(&disposition);

        if let Some(trigger_key) = parse_decision_item_key(&event_key) {
            let trigger_owned = trigger_key.to_owned();
            push_resolution(
                &mut resolved,
                trigger_owned.clone(),
                ts,
                rowid,
                Some(event_key),
            );

            if creates_thread {
                push_ts(&mut thread_decisions, trigger_owned.clone(), ts);
                if let Some(tracked) = item_key
                    .as_deref()
                    .filter(|ik| *ik != trigger_owned.as_str())
                {
                    push_ts(&mut thread_decisions, tracked.to_owned(), ts);
                }
            }
        } else if let Some(key) = item_key {
            if creates_thread {
                push_ts(&mut thread_decisions, key.clone(), ts);
            }

            push_resolution(&mut resolved, key, ts, rowid, Some(event_key));
        }
    }

    let mut thread_stmt = conn.prepare(&format!(
        "SELECT item_key, created_unix_secs FROM threads \
         WHERE {NON_SEEDED_THREADS} AND created_unix_secs >= ?1 \
         ORDER BY created_unix_secs DESC LIMIT ?2"
    ))?;

    let mut thread_rows = thread_stmt
        .query_map(rusqlite::params![since_unix_secs, fetch_limit], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    if thread_rows.len() > RESOLUTION_SCAN_LIMIT
        && let Some((_, ts)) = thread_rows.pop()
    {
        cutoff_ts = Some(cutoff_ts.map_or(ts, |cur| cur.max(ts)));
    }

    for (key, ts) in thread_rows {
        // Only dedupe threads against thread-creating decisions so a nearby skip/DM never hides an independent thread.
        if !has_nearby_ts(thread_decisions.get(&key), ts) {
            push_resolution(&mut resolved, key, ts, i64::MAX, None);
        }
    }

    for vals in resolved.values_mut() {
        vals.sort_unstable_by_key(|(ts, rowid, _)| (*ts, *rowid));
    }

    Ok((resolved, cutoff_ts))
}

fn read_sent_events(conn: &Connection) -> rusqlite::Result<SentReadResult> {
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
        return Ok(SentReadResult::default());
    }

    candidates.sort_by_key(|c| (c.created_unix_secs, c.id));
    let min_created = candidates[0].created_unix_secs;
    let (resolved, cutoff_ts) = read_resolution_events(conn, min_created)?;

    // Drop candidates at or below a resolution-scan cutoff so truncated history never reports false unresolved handoffs.
    let mut sent_capped = false;
    if let Some(cutoff) = cutoff_ts {
        let before = candidates.len();
        candidates.retain(|c| c.created_unix_secs > cutoff);
        sent_capped = candidates.len() < before;
    }

    // Match each Lead decision 1-to-1 chronologically to delivered handoffs so one skip cannot clear a newer head.
    let mut cursors: HashMap<&str, usize> = HashMap::new();
    let mut unresolved = Vec::new();
    let mut matched_handoffs: MatchedHandoffs = HashMap::new();

    for c in candidates {
        if let Some((key, list)) = resolved.get_key_value(&c.item_key) {
            let idx = cursors.entry(key.as_str()).or_insert(0);
            while *idx < list.len() && list[*idx].0 < c.created_unix_secs {
                *idx += 1;
            }

            if *idx < list.len() {
                if let Some(dec_key) = &list[*idx].2 {
                    matched_handoffs
                        .insert(dec_key.clone(), (c.event_key.clone(), c.title.clone()));
                }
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

    let sent_total = unresolved.len() as i64;
    let unresolved_keys: HashSet<String> = unresolved.iter().map(|c| c.event_key.clone()).collect();

    let sent_events = unresolved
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

    Ok(SentReadResult {
        sent_events,
        sent_total,
        sent_capped,
        unresolved_keys,
        matched_handoffs,
    })
}

fn events_query_sql(has_queue: bool) -> String {
    if !has_queue {
        return format!(
            "SELECT event_key, item_key, source, received_unix_secs, disposition, NULL \
             FROM events ORDER BY received_unix_secs DESC, rowid DESC LIMIT {EVENTS_LIMIT}"
        );
    }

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
         FROM events e \
         LEFT JOIN lead_queue q ON q.event_key = e.event_key \
         WHERE q.status IS NULL OR q.status NOT IN ({LIVE_QUEUE_STATUSES}) \
         ORDER BY e.received_unix_secs DESC, e.rowid DESC LIMIT {EVENTS_LIMIT}"
    )
}

fn read_events(
    conn: &Connection,
    has_queue: bool,
    unresolved_sent_keys: &HashSet<String>,
    matched_handoffs: &MatchedHandoffs,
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

    let events = raw
        .into_iter()
        .map(
            |(event_key, db_item_key, source, received, disposition, title)| {
                let parsed = parse_decision_item_key(&event_key).map(str::to_owned);
                let item_key = db_item_key.or_else(|| parsed.clone());
                let trigger_key = parsed.or_else(|| item_key.clone());
                let matched = matched_handoffs.get(&event_key);
                let matched_intake_key = matched.map(|(k, _)| k.as_str());
                let resolved_title = title.or_else(|| {
                    matched
                        .filter(|(_, t)| !t.trim().is_empty())
                        .map(|(_, t)| t.clone())
                });
                let unresolved = unresolved_sent_keys.contains(&event_key);

                json!({
                    "event_key": event_key,
                    "item_key": item_key,
                    "trigger_key": trigger_key,
                    "matched_intake_key": matched_intake_key,
                    "unresolved": unresolved,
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
