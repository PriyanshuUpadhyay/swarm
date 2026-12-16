//! SQLite read projection for `/api/flow`: threads, deterministic dispatch queue, and recent events.

use super::resend_policy::{
    FlowTables, RESENDABLE_EXIT_DISPOSITIONS, RESENDABLE_THREAD_STATUSES, SOURCE_GITHUB_PR,
    SOURCE_GITHUB_PR_PREFIX, START_CONFIRMATION_PREFIX, WorkspaceScope,
    github_pr_item_key_from_event_key, github_pr_number_from_key, item_in_flight_status_sql,
    thread_pr_number,
};
use rusqlite::{Connection, OpenFlags, Row};
use serde_json::{Value, json};
use std::path::Path;
use std::time::Duration;

const NON_SEEDED_THREADS: &str = "status != 'seeded'";
const SEEDED_SESSION_SENTINEL: &str = "seeded";
const DELIVERY_PENDING_STATUSES: &[&str] = &["open", "waiting"];
const PAGE_LIMIT: usize = 50;
const EVENTS_LIMIT: usize = 100;
const EVENTS_COUNT_CAP: usize = 10_000;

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

pub(super) fn read_sqlite(
    db_path: &Path,
    active_workspace: Option<(&str, &str)>,
) -> Result<FlowDbState, String> {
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
    let tables = FlowTables::probe(&tx).map_err(|e| db_err("inspect Flow schema", e))?;
    let scope = WorkspaceScope::resolve(&tx, tables.meta, active_workspace)
        .map_err(|e| db_err("read Flow workspace scope", e))?;

    let (items, items_total, waiting_total) =
        read_threads(&tx, &tables, &scope).map_err(|e| db_err("read Flow threads", e))?;

    let (pending_events, pending_total) = if tables.dispatch {
        read_pending_events(&tx).map_err(|e| db_err("read Flow dispatch queue", e))?
    } else {
        (Vec::new(), 0)
    };

    let (events, events_total, events_capped) =
        read_events(&tx, &tables, &scope).map_err(|e| db_err("read Flow events", e))?;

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

fn thread_row_json(row: &Row<'_>, scope: &WorkspaceScope<'_>) -> rusqlite::Result<Value> {
    let item_key: String = row.get(0)?;
    let source: String = row.get(1)?;
    let status: String = row.get(2)?;
    let delivery_pending = DELIVERY_PENDING_STATUSES.contains(&status.as_str());
    let github_pr_number: Option<i64> = row.get(12)?;
    let archived_payload: Option<String> = row.get(13)?;
    let has_pending: bool = row.get::<_, i64>(14)? != 0;

    let pr_number = thread_pr_number(github_pr_number, &item_key);
    let replayable = scope.is_replayable(
        &source,
        Some(&item_key),
        pr_number,
        archived_payload.as_deref(),
    );
    let can_resend =
        RESENDABLE_THREAD_STATUSES.contains(&status.as_str()) && !has_pending && replayable;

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
    tables: &FlowTables,
    scope: &WorkspaceScope<'_>,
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

    // Read the newest archive row (including empty-string tombstones) so a confirmed uncertain hold
    // supersedes older saved payloads for the same item.
    let archive_expr = if tables.archive {
        "(SELECT a.payload_json FROM dispatch_archive a \
          WHERE a.item_key = threads.item_key \
          ORDER BY a.archived_unix_secs DESC, a.event_key DESC LIMIT 1)"
            .to_owned()
    } else {
        "NULL".to_owned()
    };

    let in_flight = item_in_flight_status_sql("threads.item_key", tables);
    let pending_expr = format!("({in_flight} IS NOT NULL)");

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

    for row in wait_stmt.query_map([PAGE_LIMIT as i64], |r| thread_row_json(r, scope))? {
        items.push(row?);
    }

    let remaining = PAGE_LIMIT.saturating_sub(items.len());
    if remaining > 0 {
        let mut rest_stmt = conn.prepare(&format!(
            "SELECT {cols} FROM threads WHERE {NON_SEEDED_THREADS} AND status != 'waiting' \
             ORDER BY created_unix_secs DESC LIMIT ?1"
        ))?;

        for row in rest_stmt.query_map([remaining as i64], |r| thread_row_json(r, scope))? {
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
    if key.starts_with(SOURCE_GITHUB_PR_PREFIX) && disposition == "rule_superseded" {
        return key.rsplit_once(':').map(|(item, _)| item);
    }
    let old = key
        .strip_prefix("lead_skip:")
        .or_else(|| key.strip_prefix("lead_notify_dm:"))?;
    Some(old.rsplit_once('@').map_or(old, |(item, _)| item))
}

fn pr_exit_item_blocked(
    conn: &Connection,
    item_key: &str,
    tables: &FlowTables,
) -> rusqlite::Result<bool> {
    let in_flight = item_in_flight_status_sql("?1", tables);
    let (in_flight_hit, thread_status): (i64, Option<String>) = conn.query_row(
        &format!(
            "SELECT ({in_flight} IS NOT NULL), \
                    (SELECT status FROM threads WHERE item_key = ?1)"
        ),
        [item_key],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    Ok(in_flight_hit != 0
        || thread_status
            .as_deref()
            .is_some_and(|s| !RESENDABLE_THREAD_STATUSES.contains(&s)))
}

fn read_events(
    conn: &Connection,
    tables: &FlowTables,
    scope: &WorkspaceScope<'_>,
) -> rusqlite::Result<(Vec<Value>, i64, bool)> {
    // Exclude events currently sitting in dispatch_queue so live queued/debouncing items appear once in pending_events.
    let count_sql = if tables.dispatch {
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

    let filter = if tables.dispatch {
        "WHERE NOT EXISTS (SELECT 1 FROM dispatch_queue q WHERE q.event_key = e.event_key)"
    } else {
        ""
    };

    let has_lead = conn.table_exists(None, "lead_queue")?;
    let joins = [
        has_lead.then_some("LEFT JOIN lead_queue old ON old.event_key = e.event_key"),
        tables
            .archive
            .then_some("LEFT JOIN dispatch_archive a ON a.event_key = e.event_key"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" ");

    let disposition = if has_lead {
        "CASE old.status WHEN 'failed' THEN 'lead_failed' WHEN 'dismissed' THEN 'dismissed'
         WHEN 'send_unconfirmed' THEN 'lead_unconfirmed'
         WHEN 'delivered' THEN 'sent_to_lead' ELSE e.disposition END"
    } else {
        "e.disposition"
    };

    let title_cols = [
        has_lead.then_some("old.title"),
        Some("t.chat_title"),
        tables.archive.then_some("a.title"),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(", ");
    let title = if tables.archive || has_lead {
        format!("COALESCE({title_cols})")
    } else {
        title_cols
    };

    let item_expr = if tables.archive {
        "COALESCE(e.item_key, a.item_key)"
    } else {
        "e.item_key"
    };
    let payload_expr = if tables.archive {
        "a.payload_json"
    } else {
        "NULL"
    };

    let resendable_sql = RESENDABLE_EXIT_DISPOSITIONS
        .iter()
        .map(|d| format!("'{d}'"))
        .collect::<Vec<_>>()
        .join(", ");
    let in_flight = item_in_flight_status_sql(item_expr, tables);
    let in_flight_expr = format!(
        "CASE WHEN e.disposition IN ({resendable_sql}) AND {item_expr} IS NOT NULL \
         THEN ({in_flight} IS NOT NULL) ELSE 0 END"
    );

    let query_sql = format!(
        "SELECT e.event_key, {item_expr}, e.source, e.received_unix_secs, {disposition}, \
                {title}, {payload_expr}, e.disposition, {in_flight_expr}, t.status
         FROM events e
         {joins}
         LEFT JOIN threads t ON t.item_key = {item_expr}
         {filter}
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
            let archived_payload = row.get::<_, Option<String>>(6)?;
            let raw_disposition = row.get::<_, String>(7)?;

            let in_flight_hit = row.get::<_, i64>(8)? != 0;
            let thread_status = row.get::<_, Option<String>>(9)?;

            let display_item = item
                .as_deref()
                .or_else(|| historical_item(&key, &display_disposition));
            let pr_item = (source == SOURCE_GITHUB_PR)
                .then(|| github_pr_item_key_from_event_key(&key))
                .flatten();

            let tombstoned = archived_payload.as_deref() == Some("");
            let can_retry_disposition = RESENDABLE_EXIT_DISPOSITIONS
                .contains(&raw_disposition.as_str())
                && !key.starts_with(START_CONFIRMATION_PREFIX)
                && !tombstoned;

            let can_resend = if can_retry_disposition {
                // Deliberate: PR resend resets chat state for a fresh review, so active/waiting/skipped/
                // delivery_failed PR chats block PR exit resend (non-PR exits replay as follow-ups).
                let blocked = if item.is_some() {
                    in_flight_hit
                        || (source == SOURCE_GITHUB_PR
                            && thread_status
                                .as_deref()
                                .is_some_and(|s| !RESENDABLE_THREAD_STATUSES.contains(&s)))
                } else if let Some(pr_item_key) = pr_item.as_deref() {
                    pr_exit_item_blocked(conn, pr_item_key, tables)?
                } else {
                    false
                };

                let pr_number = pr_item.as_deref().and_then(github_pr_number_from_key);
                let replayable = scope.is_replayable(
                    &source,
                    pr_item.as_deref(),
                    pr_number,
                    archived_payload.as_deref(),
                );

                !blocked && replayable
            } else {
                false
            };

            Ok(json!({
                "event_key": key,
                "item_key": display_item,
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
