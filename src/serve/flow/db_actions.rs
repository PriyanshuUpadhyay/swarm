//! SQLite write actions (`dismiss`, `resend`) on the Flow `dispatch_queue` table.

use super::db::{PENDING_STATUS, db_err};
use super::resend_policy::{
    FlowTables, LATEST_ARCHIVE_ORDER, RESENDABLE_EXIT_DISPOSITIONS, RESENDABLE_THREAD_STATUSES,
    SOURCE_GITHUB_PR, START_CONFIRMATION_PREFIX, github_pr_item_key_from_event_key,
    github_pr_number_from_key, is_saved_payload, item_in_flight_status_sql,
    payload_matches_workspace, saved_payload_sql, thread_pr_number,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

const WRITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) enum QueueActionError {
    NotFound,
    Conflict(String),
    Db(String),
}

pub(super) enum ResendTarget {
    EventKey(String),
    ItemKey(String),
}

pub(super) enum ResendOutcome {
    Enqueued,
    AlreadyQueued,
    NeedsGithubPrFallback {
        pr_number: i64,
        item_key: String,
        event_key: Option<String>,
    },
}

struct ArchivedRow {
    event_key: String,
    item_key: String,
    source: String,
    title: String,
    payload_json: String,
}

fn open_rw(db_path: &Path) -> Result<Connection, QueueActionError> {
    if !db_path.exists() {
        return Err(QueueActionError::NotFound);
    }

    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = Connection::open_with_flags(db_path, flags)
        .map_err(|e| QueueActionError::Db(format!("Could not open Flow database: {e}")))?;
    conn.busy_timeout(WRITE_BUSY_TIMEOUT)
        .map_err(|e| QueueActionError::Db(db_err("configure Flow write timeout", e)))?;
    conn.execute_batch("PRAGMA foreign_keys = ON;")
        .map_err(|e| QueueActionError::Db(db_err("enable foreign keys", e)))?;
    Ok(conn)
}

fn guard_item_in_flight(
    tx: &Transaction<'_>,
    item_key: &str,
    tables: &FlowTables,
) -> Result<Option<ResendOutcome>, QueueActionError> {
    let expr = item_in_flight_status_sql("?1", tables);
    let state: Option<String> = tx
        .query_row(&format!("SELECT {expr}"), [item_key], |row| row.get(0))
        .map_err(|e| QueueActionError::Db(db_err("read Flow in-flight state", e)))?;

    match state.as_deref() {
        Some("uncertain") => Err(QueueActionError::Conflict(
            "This item has an unconfirmed event in the dispatch queue.".into(),
        )),
        Some(_) => Ok(Some(ResendOutcome::AlreadyQueued)),
        None => Ok(None),
    }
}

fn is_tombstoned(
    tx: &Transaction<'_>,
    tables: &FlowTables,
    event_key: &str,
) -> Result<bool, QueueActionError> {
    if !tables.archive {
        return Ok(false);
    }

    tx.query_row(
        "SELECT 1 FROM dispatch_archive WHERE event_key = ?1 AND payload_json = '' LIMIT 1",
        [event_key],
        |_| Ok(()),
    )
    .optional()
    .map(|row| row.is_some())
    .map_err(|e| QueueActionError::Db(db_err("read Flow archive tombstone", e)))
}

fn read_queue_status(
    tx: &Transaction<'_>,
    event_key: &str,
) -> Result<Option<String>, QueueActionError> {
    tx.query_row(
        &format!("SELECT {PENDING_STATUS} FROM dispatch_queue WHERE event_key = ?1"),
        [event_key],
        |row| row.get(0),
    )
    .optional()
    .map_err(|e| QueueActionError::Db(db_err("read Flow queue row", e)))
}

fn read_latest_archived_row(
    tx: &Transaction<'_>,
    where_clause: &str,
    key: &str,
    step: &str,
) -> Result<Option<ArchivedRow>, QueueActionError> {
    let sql = format!(
        "SELECT event_key, item_key, source, title, payload_json \
         FROM dispatch_archive \
         WHERE {where_clause} {LATEST_ARCHIVE_ORDER}"
    );

    tx.query_row(&sql, [key], |row| {
        Ok(ArchivedRow {
            event_key: row.get(0)?,
            item_key: row.get(1)?,
            source: row.get(2)?,
            title: row.get(3)?,
            payload_json: row.get(4)?,
        })
    })
    .optional()
    .map_err(|e| QueueActionError::Db(db_err(step, e)))
}

fn check_archived_workspace(
    payload_json: &str,
    active_workspace: (&str, &str),
) -> Result<(), QueueActionError> {
    if !payload_matches_workspace(payload_json, Some(active_workspace)) {
        return Err(QueueActionError::Conflict(
            "This event belongs to a different Flow workspace or repository.".into(),
        ));
    }
    Ok(())
}

fn enqueue_archived_row(
    tx: &Transaction<'_>,
    row: &ArchivedRow,
    now_unix_secs: i64,
) -> Result<(), QueueActionError> {
    let params = rusqlite::params![
        row.item_key,
        row.event_key,
        row.source,
        row.title,
        row.payload_json,
        now_unix_secs,
    ];

    tx.execute(
        "INSERT INTO dispatch_queue \
         (item_key, event_key, source, title, status, payload_json, \
          first_seen_unix_secs, updated_unix_secs, ready_after_unix_secs) \
         VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?6, ?6, ?6)",
        params,
    )
    .map_err(|e| QueueActionError::Db(db_err("requeue Flow event", e)))?;

    tx.execute(
        "UPDATE events SET disposition = 'queued' WHERE event_key = ?1",
        [&row.event_key],
    )
    .map_err(|e| QueueActionError::Db(db_err("update Flow event disposition", e)))?;

    Ok(())
}

fn sync_archive_on_dismiss(
    tx: &Transaction<'_>,
    event_key: &str,
    uncertain: bool,
) -> Result<(), QueueActionError> {
    if !tx
        .table_exists(None, "dispatch_archive")
        .map_err(|e| QueueActionError::Db(db_err("inspect Flow schema", e)))?
    {
        return Ok(());
    }

    // Confirmed dismissal of an uncertain hold writes an empty-payload tombstone keyed by arrival
    // time (first_seen_unix_secs) so retries never outrank later events for the same item.
    if uncertain {
        tx.execute(
            "INSERT INTO dispatch_archive \
             (event_key, item_key, source, title, payload_json, archived_unix_secs) \
             SELECT event_key, item_key, source, title, '', first_seen_unix_secs \
             FROM dispatch_queue WHERE event_key = ?1 \
             ON CONFLICT(event_key) DO UPDATE SET payload_json = ''",
            [event_key],
        )
        .map_err(|e| QueueActionError::Db(db_err("tombstone dismissed Flow hold", e)))?;
        return Ok(());
    }

    let valid_payload = saved_payload_sql("payload_json");
    tx.execute(
        &format!(
            "INSERT OR IGNORE INTO dispatch_archive \
             (event_key, item_key, source, title, payload_json, archived_unix_secs) \
             SELECT event_key, item_key, source, title, payload_json, updated_unix_secs \
             FROM dispatch_queue WHERE event_key = ?1 AND {valid_payload}"
        ),
        [event_key],
    )
    .map_err(|e| QueueActionError::Db(db_err("archive Flow queue row", e)))?;

    Ok(())
}

pub(super) fn dismiss_queued_event(
    db_path: &Path,
    event_key: &str,
    confirm_uncertain: bool,
) -> Result<(), QueueActionError> {
    let mut conn = open_rw(db_path)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| QueueActionError::Db(db_err("start Flow write transaction", e)))?;

    if !tx
        .table_exists(None, "dispatch_queue")
        .map_err(|e| QueueActionError::Db(db_err("inspect Flow schema", e)))?
    {
        return Err(QueueActionError::NotFound);
    }

    let status = read_queue_status(&tx, event_key)?;

    match status.as_deref() {
        Some("dispatching") => Err(QueueActionError::Conflict(
            "Cannot dismiss an event while Flow is dispatching it.".into(),
        )),
        Some("uncertain") if !confirm_uncertain => Err(QueueActionError::Conflict(
            "Delivery is uncertain. Check whether it succeeded before confirming dismissal.".into(),
        )),
        Some(matched @ ("debouncing" | "queued" | "uncertain")) => {
            sync_archive_on_dismiss(&tx, event_key, matched == "uncertain")?;

            tx.execute(
                "DELETE FROM dispatch_queue WHERE event_key = ?1",
                [event_key],
            )
            .map_err(|e| QueueActionError::Db(db_err("remove Flow queue row", e)))?;

            tx.execute(
                "UPDATE events SET disposition = 'dismissed' WHERE event_key = ?1",
                [event_key],
            )
            .map_err(|e| QueueActionError::Db(db_err("mark Flow event dismissed", e)))?;

            tx.commit()
                .map_err(|e| QueueActionError::Db(db_err("commit Flow dismiss", e)))?;
            Ok(())
        }
        Some(other) => Err(QueueActionError::Conflict(format!(
            "Cannot dismiss event in status '{other}'."
        ))),

        None => {
            let disposition: Option<String> = tx
                .query_row(
                    "SELECT disposition FROM events WHERE event_key = ?1",
                    [event_key],
                    |row| row.get(0),
                )
                .optional()
                .map_err(|e| QueueActionError::Db(db_err("read Flow event row", e)))?;

            if disposition.as_deref() == Some("dismissed") {
                Ok(())
            } else {
                Err(QueueActionError::NotFound)
            }
        }
    }
}

fn resend_by_event_key(
    tx: &Transaction<'_>,
    event_key: &str,
    tables: &FlowTables,
    active_workspace: (&str, &str),
    now_unix_secs: i64,
) -> Result<ResendOutcome, QueueActionError> {
    if event_key.starts_with(START_CONFIRMATION_PREFIX) {
        return Err(QueueActionError::Conflict(
            "Unconfirmed start holds cannot be resent.".into(),
        ));
    }

    let existing_status = read_queue_status(tx, event_key)?;

    match existing_status.as_deref() {
        Some("uncertain") => {
            return Err(QueueActionError::Conflict(
                "Event needs manual confirmation before resending.".into(),
            ));
        }
        Some(_) => return Ok(ResendOutcome::AlreadyQueued),
        None => {}
    }

    let event_row: Option<(String, String)> = tx
        .query_row(
            "SELECT source, disposition FROM events WHERE event_key = ?1",
            [event_key],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()
        .map_err(|e| QueueActionError::Db(db_err("read Flow event row", e)))?;

    let Some((source, disposition)) = event_row else {
        return Err(QueueActionError::NotFound);
    };

    if !RESENDABLE_EXIT_DISPOSITIONS.contains(&disposition.as_str()) {
        return Err(QueueActionError::Conflict(format!(
            "Cannot resend event in status '{disposition}'."
        )));
    }

    if is_tombstoned(tx, tables, event_key)? {
        return Err(QueueActionError::Conflict(
            "Confirmed dismissal of an uncertain hold cannot be resent.".into(),
        ));
    }

    // GitHub PR resends always go through the bridge to verify open/draft/repo state and current head.
    if source == SOURCE_GITHUB_PR {
        if let (Some(pr_number), Some(item_key)) = (
            github_pr_number_from_key(event_key),
            github_pr_item_key_from_event_key(event_key),
        ) {
            if let Some(early) = guard_item_in_flight(tx, &item_key, tables)? {
                return Ok(early);
            }

            return Ok(ResendOutcome::NeedsGithubPrFallback {
                pr_number,
                item_key,
                event_key: Some(event_key.to_owned()),
            });
        }

        return Err(QueueActionError::Conflict(
            "Cannot identify the GitHub PR number for this event.".into(),
        ));
    }

    if tables.archive
        && let Some(archived) =
            read_latest_archived_row(tx, "event_key = ?1", event_key, "read archived Flow event")?
        && is_saved_payload(&archived.payload_json)
    {
        // This event's own queue row was already checked above; any other in-flight event for the
        // same non-PR item must return Conflict instead of silently claiming AlreadyQueued.
        if guard_item_in_flight(tx, &archived.item_key, tables)?.is_some() {
            return Err(QueueActionError::Conflict(
                "Another event for this item is already in flight. Resend after it finishes."
                    .into(),
            ));
        }

        check_archived_workspace(&archived.payload_json, active_workspace)?;
        enqueue_archived_row(tx, &archived, now_unix_secs)?;
        return Ok(ResendOutcome::Enqueued);
    }

    Err(QueueActionError::Conflict(
        "Saved payload is not available for this older event.".into(),
    ))
}

fn resend_by_item_key(
    tx: &Transaction<'_>,
    item_key: &str,
    tables: &FlowTables,
    active_workspace: (&str, &str),
    now_unix_secs: i64,
) -> Result<ResendOutcome, QueueActionError> {
    if let Some(early) = guard_item_in_flight(tx, item_key, tables)? {
        return Ok(early);
    }

    let thread_row: Option<(String, String, Option<i64>)> = tx
        .query_row(
            "SELECT source, status, github_pr_number FROM threads WHERE item_key = ?1",
            [item_key],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .map_err(|e| QueueActionError::Db(db_err("read Flow chat row", e)))?;

    let Some((source, status, github_pr_number)) = thread_row else {
        return Err(QueueActionError::NotFound);
    };

    if !RESENDABLE_THREAD_STATUSES.contains(&status.as_str()) {
        return Err(QueueActionError::Conflict(format!(
            "Cannot resend chat in status '{status}'."
        )));
    }

    // GitHub PR resends always go through the bridge to verify open/draft/repo state and current head.
    if source == SOURCE_GITHUB_PR {
        if let Some(pr_number) = thread_pr_number(github_pr_number, item_key) {
            return Ok(ResendOutcome::NeedsGithubPrFallback {
                pr_number,
                item_key: item_key.to_owned(),
                event_key: None,
            });
        }

        return Err(QueueActionError::Conflict(
            "Cannot identify the GitHub PR number for this chat.".into(),
        ));
    }

    if tables.archive
        && let Some(archived) = read_latest_archived_row(
            tx,
            "item_key = ?1",
            item_key,
            "read archived Flow chat payload",
        )?
    {
        if archived.payload_json.is_empty() {
            return Err(QueueActionError::Conflict(
                "Confirmed dismissal of an uncertain hold cannot be resent.".into(),
            ));
        }

        if is_saved_payload(&archived.payload_json) {
            check_archived_workspace(&archived.payload_json, active_workspace)?;

            // Thread resendable status was validated above in this IMMEDIATE transaction.
            tx.execute(
                "UPDATE threads SET swarm_session_id = '' WHERE item_key = ?1",
                [item_key],
            )
            .map_err(|e| QueueActionError::Db(db_err("reset failed Flow chat state", e)))?;

            enqueue_archived_row(tx, &archived, now_unix_secs)?;
            return Ok(ResendOutcome::Enqueued);
        }
    }

    Err(QueueActionError::Conflict(
        "Saved payload is not available for this older chat.".into(),
    ))
}

pub(super) fn resend_flow_event(
    db_path: &Path,
    target: &ResendTarget,
    active_workspace: (&str, &str),
    now_unix_secs: i64,
) -> Result<ResendOutcome, QueueActionError> {
    let mut conn = open_rw(db_path)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| QueueActionError::Db(db_err("start Flow write transaction", e)))?;

    let tables = FlowTables::probe(&tx)
        .map_err(|e| QueueActionError::Db(db_err("inspect Flow schema", e)))?;
    if !tables.dispatch {
        return Err(QueueActionError::NotFound);
    }

    let outcome = match target {
        ResendTarget::EventKey(event_key) => {
            resend_by_event_key(&tx, event_key, &tables, active_workspace, now_unix_secs)?
        }

        ResendTarget::ItemKey(item_key) => {
            resend_by_item_key(&tx, item_key, &tables, active_workspace, now_unix_secs)?
        }
    };

    if matches!(outcome, ResendOutcome::Enqueued) {
        tx.commit()
            .map_err(|e| QueueActionError::Db(db_err("commit Flow resend", e)))?;
    }

    Ok(outcome)
}
