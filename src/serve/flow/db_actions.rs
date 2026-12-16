//! SQLite write actions (`dismiss`, `resend`) on the Flow `dispatch_queue` table.

use super::db::{
    PENDING_STATUS, RESENDABLE_EXIT_DISPOSITIONS, RESENDABLE_THREAD_STATUSES, db_err,
    github_pr_item_key_from_event_key, github_pr_number_from_key,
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

fn has_dispatch_archive(tx: &Transaction<'_>) -> Result<bool, QueueActionError> {
    tx.table_exists(None, "dispatch_archive")
        .map_err(|e| QueueActionError::Db(db_err("inspect Flow schema", e)))
}

fn active_queue_status_for_item(
    tx: &Transaction<'_>,
    item_key: &str,
) -> Result<Option<String>, QueueActionError> {
    tx.query_row(
        &format!(
            "SELECT {PENDING_STATUS} FROM dispatch_queue WHERE item_key = ?1 \
             ORDER BY (status = 'uncertain') DESC LIMIT 1"
        ),
        [item_key],
        |row| row.get(0),
    )
    .optional()
    .map_err(|e| QueueActionError::Db(db_err("read Flow queue item", e)))
}

fn enqueue_archived_row(
    tx: &Transaction<'_>,
    row: &ArchivedRow,
    now_unix_secs: i64,
) -> Result<(), QueueActionError> {
    tx.execute(
        "INSERT INTO dispatch_queue \
         (item_key, event_key, source, title, status, payload_json, \
          first_seen_unix_secs, updated_unix_secs, ready_after_unix_secs) \
         VALUES (?1, ?2, ?3, ?4, 'queued', ?5, ?6, ?6, ?6)",
        rusqlite::params![
            row.item_key,
            row.event_key,
            row.source,
            row.title,
            row.payload_json,
            now_unix_secs,
        ],
    )
    .map_err(|e| QueueActionError::Db(db_err("requeue Flow event", e)))?;

    tx.execute(
        "UPDATE events SET disposition = 'queued' WHERE event_key = ?1",
        [&row.event_key],
    )
    .map_err(|e| QueueActionError::Db(db_err("update Flow event disposition", e)))?;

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
        Some(matched @ ("debouncing" | "queued" | "uncertain")) => {
            // Preserve the payload for later Resend when dismissing a normal queued/debouncing item.
            if matched != "uncertain"
                && !event_key.starts_with("start_confirmation:")
                && has_dispatch_archive(&tx)?
            {
                tx.execute(
                    "INSERT OR IGNORE INTO dispatch_archive \
                     (event_key, item_key, source, title, payload_json, archived_unix_secs) \
                     SELECT event_key, item_key, source, title, payload_json, updated_unix_secs \
                     FROM dispatch_queue WHERE event_key = ?1 \
                     AND payload_json != '' AND payload_json != '{}'",
                    [event_key],
                )
                .map_err(|e| QueueActionError::Db(db_err("archive Flow queue row", e)))?;
            }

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
    has_archive: bool,
    now_unix_secs: i64,
) -> Result<(bool, ResendOutcome), QueueActionError> {
    if event_key.starts_with("start_confirmation:") {
        return Err(QueueActionError::Conflict(
            "Unconfirmed start holds cannot be resent.".into(),
        ));
    }

    let existing_status: Option<String> = tx
        .query_row(
            &format!("SELECT {PENDING_STATUS} FROM dispatch_queue WHERE event_key = ?1"),
            [event_key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| QueueActionError::Db(db_err("read Flow queue row", e)))?;

    match existing_status.as_deref() {
        Some("uncertain") => {
            return Err(QueueActionError::Conflict(
                "Event needs manual confirmation before resending.".into(),
            ));
        }
        Some(_) => return Ok((false, ResendOutcome::AlreadyQueued)),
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

    if has_archive {
        let archived: Option<ArchivedRow> = tx
            .query_row(
                "SELECT event_key, item_key, source, title, payload_json \
                 FROM dispatch_archive \
                 WHERE event_key = ?1 AND payload_json != '' AND payload_json != '{}'",
                [event_key],
                |row| {
                    Ok(ArchivedRow {
                        event_key: row.get(0)?,
                        item_key: row.get(1)?,
                        source: row.get(2)?,
                        title: row.get(3)?,
                        payload_json: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(|e| QueueActionError::Db(db_err("read archived Flow event", e)))?;

        if let Some(archived) = archived {
            if active_queue_status_for_item(tx, &archived.item_key)?.as_deref() == Some("uncertain")
            {
                return Err(QueueActionError::Conflict(
                    "This item has an unconfirmed event in the dispatch queue.".into(),
                ));
            }
            enqueue_archived_row(tx, &archived, now_unix_secs)?;
            return Ok((true, ResendOutcome::Enqueued));
        }
    }

    if source == "github_pr"
        && let (Some(pr_number), Some(item_key)) = (
            github_pr_number_from_key(event_key),
            github_pr_item_key_from_event_key(event_key),
        )
    {
        match active_queue_status_for_item(tx, &item_key)?.as_deref() {
            Some("uncertain") => {
                return Err(QueueActionError::Conflict(
                    "This PR has an unconfirmed event in the dispatch queue.".into(),
                ));
            }
            Some(_) => return Ok((false, ResendOutcome::AlreadyQueued)),
            None => {}
        }
        return Ok((
            false,
            ResendOutcome::NeedsGithubPrFallback {
                pr_number,
                item_key,
                event_key: Some(event_key.to_owned()),
            },
        ));
    }

    Err(QueueActionError::Conflict(
        "Saved payload is not available for this older event.".into(),
    ))
}

fn resend_by_item_key(
    tx: &Transaction<'_>,
    item_key: &str,
    has_archive: bool,
    now_unix_secs: i64,
) -> Result<(bool, ResendOutcome), QueueActionError> {
    match active_queue_status_for_item(tx, item_key)?.as_deref() {
        Some("uncertain") => {
            return Err(QueueActionError::Conflict(
                "This item has an unconfirmed event in the dispatch queue.".into(),
            ));
        }
        Some(_) => return Ok((false, ResendOutcome::AlreadyQueued)),
        None => {}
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

    if has_archive {
        let archived: Option<ArchivedRow> = tx
            .query_row(
                "SELECT event_key, item_key, source, title, payload_json \
                 FROM dispatch_archive \
                 WHERE item_key = ?1 AND payload_json != '' AND payload_json != '{}' \
                 ORDER BY archived_unix_secs DESC LIMIT 1",
                [item_key],
                |row| {
                    Ok(ArchivedRow {
                        event_key: row.get(0)?,
                        item_key: row.get(1)?,
                        source: row.get(2)?,
                        title: row.get(3)?,
                        payload_json: row.get(4)?,
                    })
                },
            )
            .optional()
            .map_err(|e| QueueActionError::Db(db_err("read archived Flow chat payload", e)))?;

        if let Some(archived) = archived {
            tx.execute(
                "UPDATE threads SET github_head_oid = NULL, swarm_session_id = '' \
                 WHERE item_key = ?1 AND status IN ('start_failed', 'ended_empty', 'missing')",
                [item_key],
            )
            .map_err(|e| QueueActionError::Db(db_err("reset failed Flow chat state", e)))?;

            enqueue_archived_row(tx, &archived, now_unix_secs)?;
            return Ok((true, ResendOutcome::Enqueued));
        }
    }

    if source == "github_pr"
        && let Some(pr_number) = github_pr_number
            .filter(|&n| n > 0)
            .or_else(|| github_pr_number_from_key(item_key))
    {
        return Ok((
            false,
            ResendOutcome::NeedsGithubPrFallback {
                pr_number,
                item_key: item_key.to_owned(),
                event_key: None,
            },
        ));
    }

    Err(QueueActionError::Conflict(
        "Saved payload is not available for this older chat.".into(),
    ))
}

pub(super) fn resend_flow_event(
    db_path: &Path,
    target: &ResendTarget,
    now_unix_secs: i64,
) -> Result<ResendOutcome, QueueActionError> {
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

    let has_archive = has_dispatch_archive(&tx)?;
    let (should_commit, outcome) = match target {
        ResendTarget::EventKey(event_key) => {
            resend_by_event_key(&tx, event_key, has_archive, now_unix_secs)?
        }
        ResendTarget::ItemKey(item_key) => {
            resend_by_item_key(&tx, item_key, has_archive, now_unix_secs)?
        }
    };

    if should_commit {
        tx.commit()
            .map_err(|e| QueueActionError::Db(db_err("commit Flow resend", e)))?;
    }

    Ok(outcome)
}
