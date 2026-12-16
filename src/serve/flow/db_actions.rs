//! SQLite write actions (`dismiss`, `resend`) on the Flow `dispatch_queue` table.

use super::db::{
    PENDING_STATUS, RESENDABLE_EXIT_DISPOSITIONS, RESENDABLE_THREAD_STATUSES,
    START_CONFIRMATION_PREFIX, db_err, github_pr_item_key_from_event_key,
    github_pr_number_from_key, has_table, saved_payload_sql, thread_pr_number,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};
use serde_json::Value;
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

fn table_present(tx: &Transaction<'_>, name: &str) -> Result<bool, QueueActionError> {
    has_table(tx, name).map_err(|e| QueueActionError::Db(db_err("inspect Flow schema", e)))
}

fn item_in_flight(
    tx: &Transaction<'_>,
    item_key: &str,
    has_attempts: bool,
) -> Result<Option<String>, QueueActionError> {
    let queued: Option<String> = tx
        .query_row(
            &format!(
                "SELECT {PENDING_STATUS} FROM dispatch_queue WHERE item_key = ?1 \
                 ORDER BY (status = 'uncertain') DESC LIMIT 1"
            ),
            [item_key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| QueueActionError::Db(db_err("read Flow queue item", e)))?;
    if queued.is_some() {
        return Ok(queued);
    }

    if has_attempts {
        let resuming: Option<i64> = tx
            .query_row(
                "SELECT 1 FROM dispatch_attempts WHERE resume_item_key = ?1 LIMIT 1",
                [item_key],
                |row| row.get(0),
            )
            .optional()
            .map_err(|e| QueueActionError::Db(db_err("read Flow resume hold", e)))?;
        if resuming.is_some() {
            return Ok(Some("dispatching".into()));
        }
    }

    Ok(None)
}

fn guard_item_in_flight(
    tx: &Transaction<'_>,
    item_key: &str,
    has_attempts: bool,
) -> Result<Option<ResendOutcome>, QueueActionError> {
    match item_in_flight(tx, item_key, has_attempts)?.as_deref() {
        Some("uncertain") => Err(QueueActionError::Conflict(
            "This item has an unconfirmed event in the dispatch queue.".into(),
        )),
        Some(_) => Ok(Some(ResendOutcome::AlreadyQueued)),
        None => Ok(None),
    }
}

fn read_archived_row(
    tx: &Transaction<'_>,
    where_clause: &str,
    key: &str,
    step: &str,
) -> Result<Option<ArchivedRow>, QueueActionError> {
    let valid_payload = saved_payload_sql("payload_json");
    let sql = format!(
        "SELECT event_key, item_key, source, title, payload_json \
         FROM dispatch_archive \
         WHERE {where_clause} AND {valid_payload} \
         ORDER BY archived_unix_secs DESC LIMIT 1"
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
    active_workspace: Option<(&str, &str)>,
) -> Result<(), QueueActionError> {
    let Some((project_cwd, repo)) = active_workspace else {
        return Ok(());
    };
    let Ok(parsed) = serde_json::from_str::<Value>(payload_json) else {
        return Ok(());
    };

    let saved_cwd = parsed["project_cwd"].as_str();
    let saved_repo = parsed["repository"].as_str();
    if saved_cwd.is_some_and(|cwd| cwd != project_cwd) || saved_repo.is_some_and(|r| r != repo) {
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

fn sync_archive_on_dismiss(
    tx: &Transaction<'_>,
    event_key: &str,
    uncertain: bool,
) -> Result<(), QueueActionError> {
    if !table_present(tx, "dispatch_archive")? {
        return Ok(());
    }

    // Confirmed dismissal of an uncertain hold must never remain replayable.
    if uncertain || event_key.starts_with(START_CONFIRMATION_PREFIX) {
        tx.execute(
            "DELETE FROM dispatch_archive WHERE event_key = ?1",
            [event_key],
        )
        .map_err(|e| QueueActionError::Db(db_err("purge archived Flow hold", e)))?;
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

    if !table_present(&tx, "dispatch_queue")? {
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

fn check_pr_thread_for_exit(
    tx: &Transaction<'_>,
    item_key: &str,
) -> Result<bool, QueueActionError> {
    let status: Option<String> = tx
        .query_row(
            "SELECT status FROM threads WHERE item_key = ?1",
            [item_key],
            |row| row.get(0),
        )
        .optional()
        .map_err(|e| QueueActionError::Db(db_err("read Flow chat row", e)))?;

    let Some(status) = status else {
        return Ok(false);
    };

    if !RESENDABLE_THREAD_STATUSES.contains(&status.as_str()) {
        return Err(QueueActionError::Conflict(format!(
            "Cannot resend PR event while its chat is in status '{status}'."
        )));
    }

    Ok(true)
}

fn resend_by_event_key(
    tx: &Transaction<'_>,
    event_key: &str,
    has_archive: bool,
    has_attempts: bool,
    active_workspace: Option<(&str, &str)>,
    now_unix_secs: i64,
) -> Result<ResendOutcome, QueueActionError> {
    if event_key.starts_with(START_CONFIRMATION_PREFIX) {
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

    if has_archive
        && let Some(archived) =
            read_archived_row(tx, "event_key = ?1", event_key, "read archived Flow event")?
    {
        if let Some(early) = guard_item_in_flight(tx, &archived.item_key, has_attempts)? {
            return Ok(early);
        }

        check_archived_workspace(&archived.payload_json, active_workspace)?;

        if archived.source == "github_pr" && check_pr_thread_for_exit(tx, &archived.item_key)? {
            tx.execute(
                "UPDATE threads SET github_head_oid = NULL, swarm_session_id = '' WHERE item_key = ?1",
                [&archived.item_key],
            )
            .map_err(|e| QueueActionError::Db(db_err("reset failed Flow chat state", e)))?;
        }

        enqueue_archived_row(tx, &archived, now_unix_secs)?;
        return Ok(ResendOutcome::Enqueued);
    }

    if source == "github_pr"
        && let (Some(pr_number), Some(item_key)) = (
            github_pr_number_from_key(event_key),
            github_pr_item_key_from_event_key(event_key),
        )
    {
        if let Some(early) = guard_item_in_flight(tx, &item_key, has_attempts)? {
            return Ok(early);
        }

        check_pr_thread_for_exit(tx, &item_key)?;

        return Ok(ResendOutcome::NeedsGithubPrFallback {
            pr_number,
            item_key,
            event_key: Some(event_key.to_owned()),
        });
    }

    Err(QueueActionError::Conflict(
        "Saved payload is not available for this older event.".into(),
    ))
}

fn resend_by_item_key(
    tx: &Transaction<'_>,
    item_key: &str,
    has_archive: bool,
    has_attempts: bool,
    active_workspace: Option<(&str, &str)>,
    now_unix_secs: i64,
) -> Result<ResendOutcome, QueueActionError> {
    if let Some(early) = guard_item_in_flight(tx, item_key, has_attempts)? {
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

    if has_archive
        && let Some(archived) = read_archived_row(
            tx,
            "item_key = ?1",
            item_key,
            "read archived Flow chat payload",
        )?
    {
        check_archived_workspace(&archived.payload_json, active_workspace)?;

        // Thread resendable status was validated above in this IMMEDIATE transaction.
        tx.execute(
            "UPDATE threads SET github_head_oid = NULL, swarm_session_id = '' WHERE item_key = ?1",
            [item_key],
        )
        .map_err(|e| QueueActionError::Db(db_err("reset failed Flow chat state", e)))?;

        enqueue_archived_row(tx, &archived, now_unix_secs)?;
        return Ok(ResendOutcome::Enqueued);
    }

    if source == "github_pr"
        && let Some(pr_number) = thread_pr_number(github_pr_number, item_key)
    {
        return Ok(ResendOutcome::NeedsGithubPrFallback {
            pr_number,
            item_key: item_key.to_owned(),
            event_key: None,
        });
    }

    Err(QueueActionError::Conflict(
        "Saved payload is not available for this older chat.".into(),
    ))
}

pub(super) fn resend_flow_event(
    db_path: &Path,
    target: &ResendTarget,
    active_workspace: Option<(&str, &str)>,
    now_unix_secs: i64,
) -> Result<ResendOutcome, QueueActionError> {
    let mut conn = open_rw(db_path)?;
    let tx = conn
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(|e| QueueActionError::Db(db_err("start Flow write transaction", e)))?;

    if !table_present(&tx, "dispatch_queue")? {
        return Err(QueueActionError::NotFound);
    }

    let has_archive = table_present(&tx, "dispatch_archive")?;
    let has_attempts = table_present(&tx, "dispatch_attempts")?;

    let outcome = match target {
        ResendTarget::EventKey(event_key) => resend_by_event_key(
            &tx,
            event_key,
            has_archive,
            has_attempts,
            active_workspace,
            now_unix_secs,
        )?,
        ResendTarget::ItemKey(item_key) => resend_by_item_key(
            &tx,
            item_key,
            has_archive,
            has_attempts,
            active_workspace,
            now_unix_secs,
        )?,
    };

    if matches!(outcome, ResendOutcome::Enqueued) {
        tx.commit()
            .map_err(|e| QueueActionError::Db(db_err("commit Flow resend", e)))?;
    }

    Ok(outcome)
}
