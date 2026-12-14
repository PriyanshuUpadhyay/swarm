//! Flow's guarded resume checks the actual chair, even when the snapshot omits archived agents.

use super::*;
use crate::cli::{FlowChair, flow_chair};
use std::time::Instant;
use swarm::providers::Provider;

enum Target {
    Live(String),
    Launch(CliCall),
}

pub(super) async fn run(
    app: &App,
    session: &str,
    expected: bool,
    launch: impl FnOnce(&CliCall) -> CliCall,
) -> Result<(String, bool), ApiError> {
    let (root, id) = (app.root.clone(), session.to_owned());
    let deadline = Instant::now() + LAUNCH_TIMEOUT;
    let target = blocking(move || prepare(&root, &id, expected, deadline)).await??;

    match target {
        Target::Live(pane) => Ok((pane, false)),
        Target::Launch(call) => {
            // The CLI unarchives after spawn. Never undo a separate owner's unarchive on failure.
            let mut restart = launch(&call);
            restart.args.push(swarm::bus::AUTOMATED_FLAG.into());
            let output = run_cli_in_cwd(app, restart, None, remaining(deadline)?).await?;
            Ok((output, true))
        }
    }
}

fn remaining(deadline: Instant) -> Result<Duration, ApiError> {
    deadline
        .checked_duration_since(Instant::now())
        .ok_or_else(|| error(StatusCode::GATEWAY_TIMEOUT, "swarm action timed out"))
}

fn prepare(root: &Path, id: &str, expected: bool, deadline: Instant) -> Result<Target, ApiError> {
    let mut db = swarm::store::open(&root.join("swarm.db"))?;
    let saved = checked_target(&db.transaction()?, id, expected)?;
    let Some(pane) = &saved.pane else {
        return Ok(Target::Launch(chat_call(&saved.cwd, Some(id))));
    };

    // No database lock across the adapter call. It can run the CLI itself.
    let mut adapter = swarm::adapter::load(root, "tmux-swarm")?;
    adapter.session_id = Some(id.to_owned());
    adapter.deadline = Some(deadline);
    let live = flow_chair(&adapter, id, pane, saved.provider)?;

    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    if checked_target(&tx, id, expected)? != saved {
        return Err(error(StatusCode::CONFLICT, "The chat's target changed."));
    }
    match live {
        FlowChair::Missing => return Ok(Target::Launch(chat_call(&saved.cwd, Some(id)))),
        FlowChair::Starting | FlowChair::Unverified => {
            return Err(error(
                StatusCode::CONFLICT,
                "Cannot verify the running chair.",
            ));
        }
        FlowChair::Ready => {}
    }

    if expected {
        remaining(deadline)?;
        tx.execute("UPDATE session SET archived_at = NULL WHERE id = ?1", [id])?;
    }
    tx.commit()?;
    Ok(Target::Live(pane.clone()))
}

#[derive(PartialEq)]
struct SavedTarget {
    cwd: String,
    pane: Option<String>,
    provider: Provider,
    chair: String,
}

fn checked_target(
    tx: &rusqlite::Transaction<'_>,
    id: &str,
    expected: bool,
) -> Result<SavedTarget, ApiError> {
    let (archived, continued) = swarm::store::continuation_source_state(tx, id)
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

    let (cwd, adapter, provider, chair, pane) = tx.query_row(
        "SELECT s.cwd, s.adapter, s.chair_provider, s.chair_id, a.pane_id FROM session s
         LEFT JOIN agent a ON a.session_id = s.id AND a.id = 'orchestrator'
         WHERE s.id = ?1",
        [id],
        |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, Option<String>>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
                row.get::<_, Option<String>>(4)?,
            ))
        },
    )?;

    if !matches!(adapter.as_deref(), None | Some("tmux-swarm")) {
        return Err(error(StatusCode::CONFLICT, "Unsupported chat adapter."));
    }

    let (Some(provider), Some(chair)) = (
        provider.as_deref().and_then(Provider::parse),
        chair.filter(|id| !id.trim().is_empty()),
    ) else {
        return Err(error(StatusCode::CONFLICT, "No saved chair identity."));
    };
    if pane.is_some() && swarm::store::provider_of(tx, id, "orchestrator")? != Some(provider) {
        return Err(error(StatusCode::CONFLICT, "The chair provider changed."));
    }
    if !Path::new(&cwd).is_absolute() || !Path::new(&cwd).is_dir() {
        return Err(error(StatusCode::CONFLICT, "The chat folder is missing."));
    }

    Ok(SavedTarget {
        cwd,
        pane,
        provider,
        chair,
    })
}
