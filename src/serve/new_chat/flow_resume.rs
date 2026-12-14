//! Flow's guarded resume stays in the session's action lane through any rollback.

use super::*;
use std::time::Instant;

pub(super) async fn run(
    app: &App,
    session: &str,
    expected: bool,
    launch: impl FnOnce(&CliCall) -> CliCall,
) -> Result<String, ApiError> {
    let (root, id) = (app.root.clone(), session.to_owned());
    let (call, archived_at) = blocking(move || prepare(&root, &id, expected)).await??;
    let deadline = Instant::now() + LAUNCH_TIMEOUT;

    match run_cli_in_cwd(app, launch(&call), None, LAUNCH_TIMEOUT).await {
        Ok(output) => Ok(output),
        Err(CliFailure::Uncertain(err)) => Err(err),
        Err(CliFailure::Failed(err)) => {
            if let Some(stamp) = archived_at {
                let (root, id) = (app.root.clone(), session.to_owned());
                blocking(move || restore_archive(&root, &id, stamp, deadline)).await??;
            }
            Err(err)
        }
    }
}

// Only hold the write lock through the archive transition: launch needs to write the pane.
fn prepare(root: &Path, id: &str, expected: bool) -> Result<(CliCall, Option<i64>), ApiError> {
    let mut db = swarm::store::open(&root.join("swarm.db"))?;
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let (archived, continued) = swarm::store::continuation_source_state(&tx, id)
        .optional()?
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown session"))?;

    if archived != expected {
        return Err(error(
            StatusCode::CONFLICT,
            "The chat's archive state changed.",
        ));
    }
    if continued {
        return Err(error(
            StatusCode::CONFLICT,
            swarm::store::CHAT_CONTINUED_MESSAGE,
        ));
    }

    let (cwd, adapter, provider, chair, stamp) = tx.query_row(
        "SELECT cwd, adapter, chair_provider, chair_id, archived_at FROM session WHERE id = ?1",
        [id],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<i64>>(4)?,
            ))
        },
    )?;

    if !matches!(adapter.as_deref(), None | Some("tmux-swarm")) {
        return Err(error(StatusCode::CONFLICT, "Unsupported chat adapter."));
    }
    if provider
        .as_deref()
        .and_then(swarm::providers::Provider::parse)
        .is_none()
        || chair.is_none_or(|id| id.trim().is_empty())
    {
        return Err(error(StatusCode::CONFLICT, "No saved chair identity."));
    }
    if !Path::new(&cwd).is_absolute() || !Path::new(&cwd).is_dir() {
        return Err(error(StatusCode::CONFLICT, "The chat folder is missing."));
    }

    if archived {
        tx.execute("UPDATE session SET archived_at = NULL WHERE id = ?1", [id])?;
    }
    tx.commit()?;
    Ok((chat_call(&cwd, Some(id)), stamp))
}

fn chair_pane(db: &rusqlite::Connection, id: &str) -> rusqlite::Result<Option<String>> {
    db.query_row(
        "SELECT pane_id FROM agent WHERE session_id = ?1 AND id = 'orchestrator'",
        [id],
        |row| row.get(0),
    )
    .optional()
    .map(Option::flatten)
}

fn restore_archive(root: &Path, id: &str, stamp: i64, deadline: Instant) -> Result<(), ApiError> {
    let mut db = swarm::store::open(&root.join("swarm.db"))?;
    let pane = chair_pane(&db, id)?;

    // Launch can fail after registering a pane, but a stopped host can leave a stale id.
    if let Some(pane) = &pane {
        let mut adapter = swarm::adapter::load(root, "tmux-swarm")?;
        adapter.session_id = Some(id.to_owned());
        adapter.deadline = Some(deadline);
        if adapter.has_pane(pane)? {
            return Ok(());
        }
    }

    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if swarm::store::continuation_source_state(&tx, id)? == (false, false)
        && chair_pane(&tx, id)? == pane
    {
        tx.execute(
            "UPDATE session SET archived_at = ?2 WHERE id = ?1",
            (id, stamp),
        )?;
    }
    tx.commit()?;
    Ok(())
}
