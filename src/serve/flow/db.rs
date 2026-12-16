//! SQLite read projection for `/api/flow`: threads, deterministic dispatch queue, and recent events.

use rusqlite::{Connection, OpenFlags, Row};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

const NON_SEEDED_THREADS: &str = "status != 'seeded'";
const SEEDED_SESSION_SENTINEL: &str = "seeded";
const DELIVERY_PENDING_STATUSES: &[&str] = &["open", "waiting"];
pub(super) const RESENDABLE_THREAD_STATUSES: &[&str] = &["start_failed", "ended_empty", "missing"];
pub(super) const RESENDABLE_EXIT_DISPOSITIONS: &[&str] = &["dispatch_failed", "dismissed"];
pub(super) const START_CONFIRMATION_PREFIX: &str = "start_confirmation:";
const PAGE_LIMIT: usize = 50;
const EVENTS_LIMIT: usize = 100;
const EVENTS_COUNT_CAP: usize = 10_000;

pub(super) fn saved_payload_sql(col: &str) -> String {
    format!("{col} != '' AND {col} != '{{}}'")
}

pub(super) fn has_table(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.table_exists(None, name)
}

pub(super) fn github_pr_number_from_key(key: &str) -> Option<i64> {
    let rest = key.strip_prefix("github_pr:")?;
    let digits = rest.split([':', '@']).next()?;
    let num: i64 = digits.parse().ok()?;
    (num > 0).then_some(num)
}

pub(super) fn thread_pr_number(github_pr_number: Option<i64>, item_key: &str) -> Option<i64> {
    github_pr_number
        .filter(|&n| n > 0)
        .or_else(|| github_pr_number_from_key(item_key))
}

pub(super) fn github_pr_item_key_from_event_key(event_key: &str) -> Option<String> {
    let (item_key, sha) = event_key.rsplit_once(':')?;
    if sha.is_empty() || github_pr_number_from_key(item_key).is_none() {
        return None;
    }
    Some(item_key.to_owned())
}

// An accepted resume returns to the queue while the chair starts. Both the
// snapshot and dismissal must treat that reservation as still in flight.
pub(super) const PENDING_STATUS: &str = "CASE
    WHEN status = 'resuming' OR (status = 'queued' AND EXISTS (
        SELECT 1 FROM dispatch_attempts a
        WHERE a.event_key = dispatch_queue.event_key AND a.resume_accepted = 1
    )) THEN 'dispatching'
    ELSE status END";

#[derive(Default)]
pub(super) struct FlowDbState {
    pub(super) items: Vec<Value>,
    pub(super) items_total: i64,
    pub(super) pending_events: Vec<Value>,
    pub(super) pending_total: i64,
    pub(super) sent_events: Vec<Value>,
    pub(super) sent_capped: bool,
    pub(super) events: Vec<Value>,
    pub(super) events_total: i64,
    pub(super) events_capped: bool,
    pub(super) waiting_total: i64,
}

pub(super) fn db_err(step: &str, err: rusqlite::Error) -> String {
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
    let has_dispatch =
        has_table(&tx, "dispatch_queue").map_err(|e| db_err("inspect Flow schema", e))?;
    let has_attempts =
        has_table(&tx, "dispatch_attempts").map_err(|e| db_err("inspect Flow schema", e))?;
    let has_archive =
        has_table(&tx, "dispatch_archive").map_err(|e| db_err("inspect Flow schema", e))?;

    let (items, items_total, waiting_total) =
        read_threads(&tx, has_dispatch, has_attempts, has_archive)
            .map_err(|e| db_err("read Flow threads", e))?;

    let (pending_events, pending_total) = if has_dispatch {
        read_pending_events(&tx).map_err(|e| db_err("read Flow dispatch queue", e))?
    } else {
        (Vec::new(), 0)
    };

    let (events, events_total, events_capped) =
        read_events(&tx, has_dispatch, has_attempts, has_archive)
            .map_err(|e| db_err("read Flow events", e))?;

    // The preserved helper needs its original read contract only while
    // waiting for the old queue to drain, not after successful installation.
    let mut sent_events = if db_path.with_file_name("flow_ctl.py").is_file() {
        super::legacy::unresolved(&tx, PAGE_LIMIT + 1)
            .map_err(|e| db_err("read undecided Flow deliveries", e))?
    } else {
        Vec::new()
    };
    let sent_capped = sent_events.len() > PAGE_LIMIT;
    sent_events.truncate(PAGE_LIMIT);

    Ok(FlowDbState {
        items,
        items_total,
        pending_events,
        pending_total,
        sent_events,
        sent_capped,
        events,
        events_total,
        events_capped,
        waiting_total,
    })
}

fn thread_row_json(row: &Row<'_>) -> rusqlite::Result<Value> {
    let item_key: String = row.get(0)?;
    let source: String = row.get(1)?;
    let status: String = row.get(2)?;
    let delivery_pending = DELIVERY_PENDING_STATUSES.contains(&status.as_str());
    let github_pr_number: Option<i64> = row.get(12)?;
    let has_archive: bool = row.get::<_, i64>(13)? != 0;
    let has_pending: bool = row.get::<_, i64>(14)? != 0;

    let has_pr_fallback =
        source == "github_pr" && thread_pr_number(github_pr_number, &item_key).is_some();
    let can_resend = RESENDABLE_THREAD_STATUSES.contains(&status.as_str())
        && !has_pending
        && (has_archive || has_pr_fallback);

    Ok(json!({
        "item_key": item_key,
        "source": source,
        "status": status,
        "delivery_pending": delivery_pending,
        "holding_worker_ids": [],
        "can_resend": can_resend,
        "title": row.get::<_, Option<String>>(3)?,

        "swarm_session_id": row.get::<_, Option<String>>(4)?,
        "swarm_workspace": row.get::<_, Option<String>>(5)?,
        "swarm_role": row.get::<_, Option<String>>(6)?,
        "source_url": row.get::<_, Option<String>>(7)?,
        "draft_pr_url": row.get::<_, Option<String>>(8)?,
        "created_unix_secs": row.get::<_, i64>(9)?,
        "replied_unix_secs": row.get::<_, Option<i64>>(10)?,
        "swarm_start_id": row.get::<_, Option<String>>(11)?,
    }))
}

fn read_threads(
    conn: &Connection,
    has_dispatch: bool,
    has_attempts: bool,
    has_archive: bool,
) -> rusqlite::Result<(Vec<Value>, i64, i64)> {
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

    let archive_expr = if has_archive {
        let valid_payload = saved_payload_sql("a.payload_json");
        format!(
            "EXISTS (SELECT 1 FROM dispatch_archive a WHERE a.item_key = threads.item_key AND {valid_payload})"
        )
    } else {
        "0".to_owned()
    };

    let pending_expr = match (has_dispatch, has_attempts) {
        (true, true) => {
            "(EXISTS (SELECT 1 FROM dispatch_queue q WHERE q.item_key = threads.item_key) \
                          OR EXISTS (SELECT 1 FROM dispatch_attempts da WHERE da.resume_item_key = threads.item_key))"
        }
        (true, false) => {
            "EXISTS (SELECT 1 FROM dispatch_queue q WHERE q.item_key = threads.item_key)"
        }
        _ => "0",
    };

    let cols = format!(
        "item_key, source, status, chat_title, \
         NULLIF(swarm_session_id, '{SEEDED_SESSION_SENTINEL}'), \
         swarm_workspace, swarm_role, source_url, draft_pr_url, \
         created_unix_secs, replied_unix_secs, NULLIF(swarm_start_id, ''), \
         github_pr_number, {archive_expr}, {pending_expr}"
    );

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

fn read_pending_events(conn: &Connection) -> rusqlite::Result<(Vec<Value>, i64)> {
    let total = conn.query_row("SELECT COUNT(*) FROM dispatch_queue", [], |r| {
        r.get::<_, i64>(0)
    })?;
    let mut stmt = conn.prepare(&format!(
        "SELECT event_key, item_key, source, title, \
         {PENDING_STATUS}, \
         first_seen_unix_secs, ready_after_unix_secs \
         FROM dispatch_queue \
         ORDER BY (status = 'uncertain') DESC, ready_after_unix_secs ASC, first_seen_unix_secs ASC \
         LIMIT {PAGE_LIMIT}"
    ))?;

    let rows = stmt.query_map([], |r| {
        Ok(json!({
            "event_key": r.get::<_, String>(0)?,
            "item_key": r.get::<_, String>(1)?,
            "source": r.get::<_, String>(2)?,
            "title": r.get::<_, String>(3)?,
            "status": r.get::<_, String>(4)?,
            "created_unix_secs": r.get::<_, i64>(5)?,
            "ready_after_unix_secs": r.get::<_, i64>(6)?,
        }))
    })?;

    Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
}

// Events recorded before a thread exists cannot store its foreign key.
fn historical_item<'a>(key: &'a str, disposition: &str) -> Option<&'a str> {
    if key.starts_with("github_pr:") && disposition == "rule_superseded" {
        return key.rsplit_once(':').map(|(item, _)| item);
    }
    let old = key
        .strip_prefix("lead_skip:")
        .or_else(|| key.strip_prefix("lead_notify_dm:"))?;
    Some(old.rsplit_once('@').map_or(old, |(item, _)| item))
}

fn read_events(
    conn: &Connection,
    has_dispatch: bool,
    has_attempts: bool,
    has_archive: bool,
) -> rusqlite::Result<(Vec<Value>, i64, bool)> {
    // Exclude events currently sitting in dispatch_queue so live queued/debouncing items appear once in pending_events.
    let count_sql = if has_dispatch {
        "SELECT COUNT(*) FROM (\
           SELECT 1 FROM events e \
           LEFT JOIN dispatch_queue q ON q.event_key = e.event_key \
           WHERE q.event_key IS NULL \
           ORDER BY e.received_unix_secs DESC, e.rowid DESC LIMIT ?1\
         )"
    } else {
        "SELECT COUNT(*) FROM (SELECT 1 FROM events ORDER BY received_unix_secs DESC LIMIT ?1)"
    };

    let raw_count = conn.query_row(count_sql, [(EVENTS_COUNT_CAP + 1) as i64], |row| {
        row.get::<_, i64>(0)
    })?;
    let events_capped = raw_count > EVENTS_COUNT_CAP as i64;
    let total = raw_count.min(EVENTS_COUNT_CAP as i64);

    let filter = if has_dispatch {
        "WHERE NOT EXISTS (SELECT 1 FROM dispatch_queue q WHERE q.event_key = e.event_key)"
    } else {
        ""
    };

    let has_lead = has_table(conn, "lead_queue")?;
    let lead_join = if has_lead {
        "LEFT JOIN lead_queue old ON old.event_key = e.event_key"
    } else {
        ""
    };

    let archive_join = if has_archive {
        "LEFT JOIN dispatch_archive a ON a.event_key = e.event_key"
    } else {
        ""
    };

    let disposition = if has_lead {
        "CASE old.status WHEN 'failed' THEN 'lead_failed' WHEN 'dismissed' THEN 'dismissed'
         WHEN 'send_unconfirmed' THEN 'lead_unconfirmed'
         WHEN 'delivered' THEN 'sent_to_lead' ELSE e.disposition END"
    } else {
        "e.disposition"
    };

    let title = match (has_archive, has_lead) {
        (true, true) => "COALESCE(a.title, old.title, t.chat_title)",
        (true, false) => "COALESCE(a.title, t.chat_title)",
        (false, true) => "COALESCE(old.title, t.chat_title)",
        (false, false) => "t.chat_title",
    };

    let item_expr = if has_archive {
        "COALESCE(e.item_key, a.item_key)"
    } else {
        "e.item_key"
    };

    let archived_expr = if has_archive {
        let valid_payload = saved_payload_sql("a.payload_json");
        format!("(a.event_key IS NOT NULL AND {valid_payload})")
    } else {
        "0".to_owned()
    };

    let query_sql = format!(
        "SELECT e.event_key, {item_expr}, e.source, e.received_unix_secs, {disposition}, \
                {title}, {archived_expr}, e.disposition
         FROM events e
         LEFT JOIN threads t ON t.item_key = e.item_key
         {lead_join} {archive_join} {filter}
         ORDER BY e.received_unix_secs DESC, e.rowid DESC LIMIT {EVENTS_LIMIT}"
    );

    let mut stmt = conn.prepare(&query_sql)?;
    let events = stmt
        .query_map([], |row| {
            let key = row.get::<_, String>(0)?;
            let item = row.get::<_, Option<String>>(1)?;
            let source = row.get::<_, String>(2)?;
            let received = row.get::<_, i64>(3)?;
            let display_disposition = row.get::<_, String>(4)?;
            let title = row.get::<_, Option<String>>(5)?;
            let has_saved_payload = row.get::<_, i64>(6)? != 0;
            let raw_disposition = row.get::<_, String>(7)?;

            let item = item
                .as_deref()
                .or_else(|| historical_item(&key, &display_disposition));
            let pr_item = (source == "github_pr")
                .then(|| github_pr_item_key_from_event_key(&key))
                .flatten();
            let resolved_item = item.or(pr_item.as_deref());

            let blocked_by_state = resolved_item.is_some_and(|ik| {
                event_item_blocked(conn, ik, &source, has_dispatch, has_attempts)
            });
            let can_resend = RESENDABLE_EXIT_DISPOSITIONS.contains(&raw_disposition.as_str())
                && !key.starts_with(START_CONFIRMATION_PREFIX)
                && !blocked_by_state
                && (has_saved_payload || pr_item.is_some());

            Ok(json!({
                "event_key": key,
                "item_key": item,
                "source": source,
                "received_unix_secs": received,
                "disposition": display_disposition,
                "title": title,
                "can_resend": can_resend,
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    Ok((events, total, events_capped))
}

fn event_item_blocked(
    conn: &Connection,
    item_key: &str,
    source: &str,
    has_dispatch: bool,
    has_attempts: bool,
) -> bool {
    if has_dispatch {
        let queued = conn
            .query_row(
                "SELECT 1 FROM dispatch_queue WHERE item_key = ?1 LIMIT 1",
                [item_key],
                |_| Ok(()),
            )
            .is_ok();
        if queued {
            return true;
        }
    }

    if has_attempts {
        let resuming = conn
            .query_row(
                "SELECT 1 FROM dispatch_attempts WHERE resume_item_key = ?1 LIMIT 1",
                [item_key],
                |_| Ok(()),
            )
            .is_ok();
        if resuming {
            return true;
        }
    }

    if source == "github_pr" {
        let thread_status: Option<String> = conn
            .query_row(
                "SELECT status FROM threads WHERE item_key = ?1",
                [item_key],
                |row| row.get(0),
            )
            .ok();
        if let Some(status) = thread_status
            && !RESENDABLE_THREAD_STATUSES.contains(&status.as_str())
        {
            return true;
        }
    }

    false
}
