//! Server snapshot.

use super::*;

pub(super) fn read_connection(root: &Path) -> rusqlite::Result<rusqlite::Connection> {
    swarm::store::open_to_read(&root.join("swarm.db"))
}

pub(super) async fn snapshot(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    blocking(move || {
        let mut reply = snapshot_value(&app).map_err(|err| {
            eprintln!("swarm serve: {err}");
            error(StatusCode::INTERNAL_SERVER_ERROR, "snapshot failed")
        })?;
        stamp_turn_clocks(&mut reply["agents"], discovery::now());
        Ok(Json(reply))
    })
    .await?
}

/// Each live chat's chair log that its chair's id found but its row did not hold, by session id,
/// with the chair (provider, id) the log belongs to.
pub(super) type FoundChairLogs = HashMap<String, ((String, String), String)>;

pub(super) fn snapshot_value(app: &Server) -> Result<Value, Box<dyn std::error::Error>> {
    let connection = read_connection(&app.root)?;
    let mut found = FoundChairLogs::new();
    let mut sessions = Vec::new();
    // The newest archived sessions too (the store's limit, newest first), apart, so the sidebar can
    // list them under their workspace.
    let mut archived = Vec::new();
    for row in swarm::store::sessions_with_archived(&connection, true)? {
        let is_archived = row.archived_at.is_some();
        let cwd = row.cwd.clone();
        let chair_log = chair_log(&row, is_archived);

        if let (Some(log), Some(provider), Some(chair_id)) =
            (&chair_log, &row.chair_provider, &row.chair_id)
            && row.chair_log.as_deref().is_none_or(str::is_empty)
        {
            let chair = (provider.clone(), chair_id.clone());
            found.insert(row.id.clone(), (chair, log.clone()));
        }

        let session = swarm::bus::Session {
            id: row.id,
            talk_mode: row.talk_mode,
            adapter: row.adapter,
            cwd: row.cwd,
            created_at: row.created_at,
            chair_provider: row.chair_provider,
            chair_id: row.chair_id,
            chair_log,
            continuation_of: row.continuation_of,
            branch_of: row.branch_of,
            agents: row.agents,
            messages: row.messages,
            last_message_at: row.last_message_at,
            archived_at_s: row.archived_at,
        };
        let mut session = serde_json::to_value(session)?;

        let mut directories = app.directories.lock().unwrap();
        let (project, workspace) = directories.entry(cwd.clone()).or_insert_with(|| {
            let git = |flag: &str| {
                std::process::Command::new("git")
                    .args(["-C", &cwd, "rev-parse", "--path-format=absolute", flag])
                    .output()
                    .ok()
                    .filter(|output| output.status.success())
                    .and_then(|output| String::from_utf8(output.stdout).ok())
                    .map(|text| text.trim().to_owned())
                    .filter(|text| !text.is_empty())
            };
            let project = git("--git-common-dir").and_then(|path| {
                Path::new(&path)
                    .parent()
                    .map(|parent| parent.to_string_lossy().into_owned())
            });
            (project, git("--show-toplevel").unwrap_or(cwd))
        });
        session["project"] = json!(project);
        session["workspace"] = json!(workspace);

        if is_archived {
            archived.push(session);
        } else {
            sessions.push(session);
        }
    }

    app.found_chair_logs.lock().unwrap().extend(found);

    let (version, agents) = {
        let hub = app.hub.lock().unwrap();
        (hub.version, hub.agents.clone())
    };
    let archive_window_full = archived.len() >= swarm::store::ARCHIVED_SESSIONS_LIMIT as usize;
    Ok(json!({
        "version": version, "sessions": sessions, "archived": archived,
        "archive_window_full": archive_window_full, "agents": agents,
    }))
}

/// Stores the chair logs that snapshots found ([`FoundChairLogs`]), so later snapshots read them
/// from the row and skip the provider's log folders. The tree refresh calls it after its snapshot,
/// not a GET, so the folders are searched once per pass. All writes share one transaction, as
/// after an upgrade one pass finds a log for each live chat. A failed write only leaves the search
/// for the next pass.
pub(super) fn store_found_chair_logs(app: &Server) {
    let found = std::mem::take(&mut *app.found_chair_logs.lock().unwrap());
    if found.is_empty() {
        return;
    }

    let stored = || -> Result<(), Box<dyn std::error::Error>> {
        let mut db = swarm::store::open(&app.root.join("swarm.db"))?;
        let transaction = db.transaction()?;
        for (session, ((provider, chair_id), log)) in &found {
            let chair = (provider.as_str(), chair_id.as_str());
            swarm::store::store_found_chair_log(&transaction, session, chair, Path::new(log))?;
        }
        Ok(transaction.commit()?)
    };
    if let Err(err) = stored() {
        eprintln!("swarm serve: could not store a chair log: {err}");
    }
}

// A changing clock belongs to the HTTP reply, not the tree cache or its revision.
fn stamp_turn_clocks(agents: &mut Value, now: i64) {
    for rows in agents
        .as_object_mut()
        .into_iter()
        .flat_map(|map| map.values_mut())
    {
        for agent in rows.as_array_mut().into_iter().flatten() {
            if agent["turn_start_time_s"]
                .as_i64()
                .is_some_and(|start| start > 0 && start <= now)
            {
                agent["turn_clock_time_s"] = json!(now);
            }
        }
    }
}

#[cfg(test)]
#[path = "snapshot/tests.rs"]
mod tests;

/// The chair's stored log, or for a live chat the log its id names. A new chair's hook stores its
/// log only at the end of its first turn, but the file exists from the turn's start, so the page
/// can show that turn live (ADR 0131). The tree refresh stores a log found this way
/// ([`store_found_chair_logs`]).
pub(super) fn chair_log(row: &swarm::store::SessionRow, archived: bool) -> Option<String> {
    row.chair_log
        .clone()
        .filter(|log| !log.is_empty())
        .or_else(|| {
            (!archived)
                .then(|| crate::resolved_chair_log(row))
                .flatten()
                .map(|path| path.to_string_lossy().into_owned())
        })
}
