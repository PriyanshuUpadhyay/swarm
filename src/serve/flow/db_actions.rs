//! SQLite write action (`dismiss`) on the Flow `dispatch_queue` table.

use super::db::{PENDING_STATUS, db_err};
use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior};
use std::path::Path;
use std::time::Duration;

const WRITE_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

pub(super) enum QueueActionError {
    NotFound,
    Conflict(String),
    Db(String),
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

pub(super) fn dismiss_queued_event(
    db_path: &Path,
    event_key: &str,
    confirm_uncertain: bool,
) -> Result<(), QueueActionError> {
    let mut conn = open_rw(db_path)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| QueueActionError::Db(db_err("start Flow write transaction", e)))?;

    let has_dispatch = tx
        .table_exists(None, "dispatch_queue")
        .map_err(|e| QueueActionError::Db(db_err("inspect Flow schema", e)))?;
    if !has_dispatch {
        return Err(QueueActionError::NotFound);
    }

    let status: Option<String> = tx
        .query_row(
            &format!("SELECT {PENDING_STATUS} FROM dispatch_queue WHERE event_key = ?1"),
            [event_key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| QueueActionError::Db(db_err("read Flow queue row", e)))?;

    match status.as_deref() {
        Some("dispatching") => Err(QueueActionError::Conflict(
            "Cannot dismiss an event while Flow is dispatching it.".into(),
        )),
        Some("uncertain") if !confirm_uncertain => Err(QueueActionError::Conflict(
            "Delivery is uncertain. Check whether it succeeded before confirming dismissal.".into(),
        )),
        Some("debouncing" | "queued" | "uncertain") => {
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
