//! SQLite write actions (`resend`, `dismiss`) on the Flow `lead_queue` table.

use super::db::db_err;
use super::db_sent::read_sent_resolution_keys;
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

const WRITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) enum QueueActionError {
    NotFound,
    Conflict(String),
    Db(String),
}

struct QueueRowData {
    source: String,
    item_key: String,
    title: String,
    payload: String,
    created_unix_secs: i64,
    delivered_unix_secs: Option<i64>,
}

enum QueueRowTiming {
    RequeueAt(i64),
    Preserve,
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

fn with_queue_write<T>(
    db_path: &Path,
    event_key: &str,
    commit_step: &str,
    f: impl FnOnce(&Transaction<'_>, &str) -> Result<(bool, T), QueueActionError>,
) -> Result<T, QueueActionError> {
    let mut conn = open_rw(db_path)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| QueueActionError::Db(db_err("start Flow write transaction", e)))?;

    let status = load_queue_status(&tx, event_key)?;
    let (should_commit, out) = f(&tx, &status)?;
    if should_commit {
        tx.commit()
            .map_err(|e| QueueActionError::Db(db_err(commit_step, e)))?;
    }

    Ok(out)
}

fn ensure_unresolved_delivered(
    tx: &Transaction<'_>,
    event_key: &str,
) -> Result<(), QueueActionError> {
    let sent = read_sent_resolution_keys(tx)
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

fn load_queue_row(tx: &Transaction<'_>, event_key: &str) -> Result<QueueRowData, QueueActionError> {
    tx.query_row(
        "SELECT source, item_key, title, payload, created_unix_secs, delivered_unix_secs \
         FROM lead_queue WHERE event_key = ?1",
        [event_key],
        |r| {
            Ok(QueueRowData {
                source: r.get(0)?,
                item_key: r.get(1)?,
                title: r.get(2)?,
                payload: r.get(3)?,
                created_unix_secs: r.get(4)?,
                delivered_unix_secs: r.get(5)?,
            })
        },
    )
    .map_err(|e| QueueActionError::Db(db_err("read Flow queue payload", e)))
}

fn replace_queue_row(
    tx: &Transaction<'_>,
    event_key: &str,
    new_status: &str,
    timing: QueueRowTiming,
) -> Result<(), QueueActionError> {
    let row = load_queue_row(tx, event_key)?;
    let (created_val, delivered_val) = match timing {
        QueueRowTiming::RequeueAt(now) => (now, None),
        QueueRowTiming::Preserve => (row.created_unix_secs, row.delivered_unix_secs),
    };

    tx.execute("DELETE FROM lead_queue WHERE event_key = ?1", [event_key])
        .map_err(|e| QueueActionError::Db(db_err("remove old Flow queue row", e)))?;

    tx.execute(
        "INSERT INTO lead_queue \
         (event_key, source, item_key, title, payload, status, created_unix_secs, delivered_unix_secs) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        rusqlite::params![
            event_key,
            row.source,
            row.item_key,
            row.title,
            row.payload,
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
    with_queue_write(db_path, event_key, "commit Flow resend", |tx, status| {
        match status {
            "pending" | "starting" => Ok((false, false)),
            "delivered" | "failed" | "dismissed" => {
                if status == "delivered" {
                    ensure_unresolved_delivered(tx, event_key)?;
                }

                // Re-insert so AUTOINCREMENT assigns a fresh highest id inside the SENT_SCAN_LIMIT window.
                replace_queue_row(
                    tx,
                    event_key,
                    "pending",
                    QueueRowTiming::RequeueAt(now_unix_secs),
                )?;
                Ok((true, true))
            }
            other => Err(QueueActionError::Conflict(format!(
                "Cannot resend event in status '{other}'."
            ))),
        }
    })
}

pub(super) fn dismiss_lead_event(db_path: &Path, event_key: &str) -> Result<(), QueueActionError> {
    with_queue_write(db_path, event_key, "commit Flow dismiss", |tx, status| {
        match status {
            "dismissed" => Ok((false, ())),
            "starting" => Err(QueueActionError::Conflict(
                "Cannot dismiss an event while Flow Lead is starting.".into(),
            )),
            "pending" => {
                // Re-insert with a new id so any pre-upgrade bridge holding the old id cannot overwrite 'dismissed'.
                replace_queue_row(tx, event_key, "dismissed", QueueRowTiming::Preserve)?;
                Ok((true, ()))
            }
            "delivered" | "failed" => {
                if status == "delivered" {
                    ensure_unresolved_delivered(tx, event_key)?;
                }

                tx.execute(
                    "UPDATE lead_queue SET status = 'dismissed' WHERE event_key = ?1",
                    [event_key],
                )
                .map_err(|e| QueueActionError::Db(db_err("dismiss Flow event", e)))?;
                Ok((true, ()))
            }
            other => Err(QueueActionError::Conflict(format!(
                "Cannot dismiss event in status '{other}'."
            ))),
        }
    })
}
