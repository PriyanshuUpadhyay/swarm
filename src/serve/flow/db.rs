//! SQLite read projection for `/api/flow`: threads, live/sent Lead queue, and recent events.

use super::db_decisions::parse_decision_item_key;
use super::db_sent::{MatchedHandoffs, SentReadResult, read_sent_events};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Row, Transaction, TransactionBehavior};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

const LIVE_QUEUE_STATUSES: &str = "'pending', 'starting'";
const WRITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) enum QueueActionError {
    NotFound,
    Conflict(String),
    Db(String),
}
pub(super) const NON_SEEDED_THREADS: &str = "status != 'seeded'";
const SEEDED_SESSION_SENTINEL: &str = "seeded";
const DELIVERY_PENDING_STATUSES: &[&str] = &["open", "waiting"];
pub(super) const PAGE_LIMIT: usize = 50;
const EVENTS_LIMIT: usize = 100;
// Bounds per-poll event-total scans where the events table is append-only.
const EVENTS_COUNT_CAP: usize = 10_000;

#[derive(Default)]
pub(super) struct FlowDbState {
    pub(super) items: Vec<Value>,
    pub(super) items_total: i64,
    pub(super) pending_events: Vec<Value>,
    pub(super) pending_total: i64,
    pub(super) sent_events: Vec<Value>,
    pub(super) sent_total: i64,
    pub(super) sent_stale_total: i64,
    pub(super) sent_capped: bool,
    pub(super) events: Vec<Value>,
    pub(super) events_total: i64,
    pub(super) events_capped: bool,
    pub(super) lead_session_id: Option<String>,
    pub(super) waiting_total: i64,
}

pub(super) enum QueueTime {
    Pending,
    Delivered(Option<i64>),
}

fn db_err(step: &str, err: rusqlite::Error) -> String {
    format!("Could not {step}: {err}")
}

pub(super) fn read_sqlite(db_path: &Path, now_unix_secs: i64) -> Result<FlowDbState, String> {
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
    let (items, items_total, waiting_total) =
        read_threads(&tx).map_err(|e| db_err("read Flow threads", e))?;

    let (pending_events, pending_total) = if has_queue {
        read_pending_events(&tx).map_err(|e| db_err("read Flow lead queue", e))?
    } else {
        (Vec::new(), 0)
    };

    let sent_res = if has_queue {
        read_sent_events(&tx, now_unix_secs).map_err(|e| db_err("read Flow sent events", e))?
    } else {
        SentReadResult::default()
    };

    let (events, events_total, events_capped) = read_events(
        &tx,
        has_queue,
        &sent_res.unresolved_keys,
        &sent_res.matched_handoffs,
    )
    .map_err(|e| db_err("read Flow events", e))?;

    Ok(FlowDbState {
        items,
        items_total,
        pending_events,
        pending_total,
        sent_events: sent_res.sent_events,
        sent_total: sent_res.sent_total,
        sent_stale_total: sent_res.sent_stale_total,
        sent_capped: sent_res.sent_capped,
        events,
        events_total,
        events_capped,
        lead_session_id: read_meta(&tx, "lead_session_id"),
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

fn thread_row_json(row: &Row<'_>) -> rusqlite::Result<Value> {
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
}

fn read_threads(conn: &Connection) -> rusqlite::Result<(Vec<Value>, i64, i64)> {
    let total = conn.query_row(
        &format!("SELECT COUNT(*) FROM threads WHERE {NON_SEEDED_THREADS}"),
        [],
        |row| row.get::<_, i64>(0),
    )?;
    let waiting_total = conn.query_row(
        &format!("SELECT COUNT(*) FROM threads WHERE {NON_SEEDED_THREADS} AND status = 'waiting'"),
        [],
        |row| row.get::<_, i64>(0),
    )?;

    let cols = format!(
        "item_key, source, status, chat_title, \
         NULLIF(swarm_session_id, '{SEEDED_SESSION_SENTINEL}'), \
         swarm_workspace, swarm_role, source_url, draft_pr_url, \
         created_unix_secs, replied_unix_secs"
    );

    // Split waiting vs other non-seeded rows so both queries use indexes without a temp B-tree sort.
    let mut items = Vec::with_capacity(PAGE_LIMIT);
    let mut wait_stmt = conn.prepare(&format!(
        "SELECT {cols} FROM threads WHERE {NON_SEEDED_THREADS} AND status = 'waiting' \
         ORDER BY created_unix_secs DESC LIMIT ?1"
    ))?;

    for row in wait_stmt.query_map([PAGE_LIMIT as i64], thread_row_json)? {
        items.push(row?);
    }

    let remaining = PAGE_LIMIT.saturating_sub(items.len());
    if remaining > 0 {
        let mut rest_stmt = conn.prepare(&format!(
            "SELECT {cols} FROM threads WHERE {NON_SEEDED_THREADS} AND status != 'waiting' \
             ORDER BY created_unix_secs DESC LIMIT ?1"
        ))?;

        for row in rest_stmt.query_map([remaining as i64], thread_row_json)? {
            items.push(row?);
        }
    }

    Ok((items, total, waiting_total))
}

pub(super) fn queue_row_json(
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
                  WHEN 'dismissed' THEN 'dismissed' \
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
) -> rusqlite::Result<(Vec<Value>, i64, bool)> {
    // Cap eligible event rows directly so pending/starting queue entries never distort events_total.
    let count_sql = if has_queue {
        format!(
            "SELECT COUNT(*) FROM (\
               SELECT 1 FROM events e \
               LEFT JOIN lead_queue q ON q.event_key = e.event_key \
               WHERE q.status IS NULL OR q.status NOT IN ({LIVE_QUEUE_STATUSES}) \
               ORDER BY e.received_unix_secs DESC, e.rowid DESC LIMIT ?1\
             )"
        )
    } else {
        "SELECT COUNT(*) FROM (SELECT 1 FROM events ORDER BY received_unix_secs DESC LIMIT ?1)"
            .to_owned()
    };

    let raw_count = conn.query_row(&count_sql, [(EVENTS_COUNT_CAP + 1) as i64], |row| {
        row.get::<_, i64>(0)
    })?;

    let events_capped = raw_count > EVENTS_COUNT_CAP as i64;
    let total = raw_count.min(EVENTS_COUNT_CAP as i64);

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
                let resolved_title = title.or_else(|| {
                    matched
                        .filter(|m| !m.title.trim().is_empty())
                        .map(|m| m.title.clone())
                });

                let mut val = json!({
                    "event_key": event_key,
                    "item_key": item_key,
                    "trigger_key": trigger_key,
                    "unresolved": unresolved_sent_keys.contains(&event_key),
                    "source": source,
                    "received_unix_secs": received,
                    "disposition": disposition,
                    "title": resolved_title,
                });

                // Omit matched_intake_key(s) when lead_queue is absent so legacy DBs use client fallback pairing.
                if has_queue {
                    val["matched_intake_key"] = json!(matched.map(|m| m.latest_key.as_str()));
                    val["matched_intake_keys"] =
                        json!(matched.map(|m| m.intake_keys.as_slice()).unwrap_or(&[]));
                }

                val
            },
        )
        .collect();

    Ok((events, total, events_capped))
}

fn open_rw(db_path: &Path) -> Result<Connection, QueueActionError> {
    if !db_path.exists() {
        return Err(QueueActionError::NotFound);
    }

    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags)
        .map_err(|e| QueueActionError::Db(format!("Could not open Flow database: {e}")))?;
    let _ = conn.busy_timeout(WRITE_BUSY_TIMEOUT);
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|e| QueueActionError::Db(db_err("enable foreign keys", e)))?;
    Ok(conn)
}

fn load_queue_status(tx: &Transaction<'_>, event_key: &str) -> Result<String, QueueActionError> {
    let has_queue = tx
        .table_exists(None, "lead_queue")
        .map_err(|e| QueueActionError::Db(db_err("inspect Flow schema", e)))?;
    if !has_queue {
        return Err(QueueActionError::NotFound);
    }

    let status: Option<String> = tx
        .query_row(
            "SELECT status FROM lead_queue WHERE event_key = ?1",
            [event_key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| QueueActionError::Db(db_err("read Flow queue row", e)))?;

    status.ok_or(QueueActionError::NotFound)
}

fn ensure_unresolved_delivered(
    tx: &Transaction<'_>,
    event_key: &str,
) -> Result<(), QueueActionError> {
    let sent = read_sent_events(tx, 0)
        .map_err(|e| QueueActionError::Db(db_err("check Flow event resolution", e)))?;
    if sent.unresolved_keys.contains(event_key) {
        return Ok(());
    }
    if sent.scanned_keys.contains(event_key) {
        return Err(QueueActionError::Conflict(
            "Lead already recorded a decision for this event.".into(),
        ));
    }
    Err(QueueActionError::Conflict(
        "Event is older than the active resolution window; refresh Flow before retrying.".into(),
    ))
}

fn replace_queue_row(
    tx: &Transaction<'_>,
    event_key: &str,
    new_status: &str,
    new_created: Option<i64>,
    clear_delivered: bool,
) -> Result<(), QueueActionError> {
    let (source, item_key, title, payload, created, delivered): (
        String,
        String,
        String,
        String,
        i64,
        Option<i64>,
    ) = tx
        .query_row(
            "SELECT source, item_key, title, payload, created_unix_secs, delivered_unix_secs \
             FROM lead_queue WHERE event_key = ?1",
            [event_key],
            |r| {
                Ok((
                    r.get(0)?,
                    r.get(1)?,
                    r.get(2)?,
                    r.get(3)?,
                    r.get(4)?,
                    r.get(5)?,
                ))
            },
        )
        .map_err(|e| QueueActionError::Db(db_err("read Flow queue payload", e)))?;

    let created_val = new_created.unwrap_or(created);
    let delivered_val = if clear_delivered { None } else { delivered };

    tx.execute("DELETE FROM lead_queue WHERE event_key = ?1", [event_key])
        .map_err(|e| QueueActionError::Db(db_err("remove old Flow queue row", e)))?;

    tx.execute(
        "INSERT INTO lead_queue \
         (event_key, source, item_key, title, payload, status, created_unix_secs, delivered_unix_secs) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![
            event_key,
            source,
            item_key,
            title,
            payload,
            new_status,
            created_val,
            delivered_val
        ],
    )
    .map_err(|e| QueueActionError::Db(db_err("update Flow queue row", e)))?;
    Ok(())
}

pub(super) fn resend_lead_event(
    db_path: &Path,
    event_key: &str,
    now_unix_secs: i64,
) -> Result<bool, QueueActionError> {
    let mut conn = open_rw(db_path)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| QueueActionError::Db(db_err("start Flow write transaction", e)))?;

    let status = load_queue_status(&tx, event_key)?;

    match status.as_str() {
        "pending" | "starting" => Ok(false),
        "delivered" | "failed" | "dismissed" => {
            if status == "delivered" {
                ensure_unresolved_delivered(&tx, event_key)?;
            }

            // Re-insert so AUTOINCREMENT assigns a fresh highest id inside the 500-row sent scan window.
            replace_queue_row(&tx, event_key, "pending", Some(now_unix_secs), true)?;

            tx.commit()
                .map_err(|e| QueueActionError::Db(db_err("commit Flow resend", e)))?;
            Ok(true)
        }
        other => Err(QueueActionError::Conflict(format!(
            "Cannot resend event in status '{other}'."
        ))),
    }
}

pub(super) fn dismiss_lead_event(db_path: &Path, event_key: &str) -> Result<(), QueueActionError> {
    let mut conn = open_rw(db_path)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| QueueActionError::Db(db_err("start Flow write transaction", e)))?;

    let status = load_queue_status(&tx, event_key)?;

    match status.as_str() {
        "dismissed" => Ok(()),
        "starting" => Err(QueueActionError::Conflict(
            "Cannot dismiss an event while Flow Lead is starting.".into(),
        )),
        "pending" => {
            // Re-insert with a new id so any pre-upgrade bridge holding the old id cannot overwrite 'dismissed'.
            replace_queue_row(&tx, event_key, "dismissed", None, false)?;

            tx.commit()
                .map_err(|e| QueueActionError::Db(db_err("commit Flow dismiss", e)))?;
            Ok(())
        }
        "delivered" | "failed" => {
            if status == "delivered" {
                ensure_unresolved_delivered(&tx, event_key)?;
            }

            tx.execute(
                "UPDATE lead_queue SET status = 'dismissed' WHERE event_key = ?1",
                [event_key],
            )
            .map_err(|e| QueueActionError::Db(db_err("dismiss Flow event", e)))?;

            tx.commit()
                .map_err(|e| QueueActionError::Db(db_err("commit Flow dismiss", e)))?;
            Ok(())
        }
        other => Err(QueueActionError::Conflict(format!(
            "Cannot dismiss event in status '{other}'."
        ))),
    }
}
