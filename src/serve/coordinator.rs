//! Server coordinator.

use super::*;
use swarm::view::transcript::{markdown::display, queue_wire};

pub(super) fn start_coordinator(app: &App, action_queue: mpsc::Receiver<ActionJob>) {
    start_action_queue(app, action_queue);

    let weak = Arc::downgrade(app);
    std::thread::spawn(move || {
        let mut reader = fields::FieldReader::default();
        while let Some(app) = weak.upgrade() {
            if app.stopped.load(Ordering::Relaxed) {
                break;
            }
            refresh_tree_fields(&app, &mut reader);
            drop(app);
            std::thread::sleep(Duration::from_secs(2));
        }
    });

    let weak = Arc::downgrade(app);
    std::thread::spawn(move || {
        let Some(app) = weak.upgrade() else {
            return;
        };
        let connection = swarm::store::open(&app.root.join("swarm.db"));
        let Ok(mut connection) = connection else {
            eprintln!("swarm serve: coordinator database open failed");
            return;
        };
        drop(app);
        let mut last_tree = None;
        let mut last_listings = BTreeMap::new();
        let mut cache = crate::cli::ListingCache::default();
        let mut running = RunningTasks::default();
        loop {
            let Some(app) = weak.upgrade() else {
                break;
            };
            if app.stopped.load(Ordering::Relaxed) {
                break;
            }
            let started = std::time::Instant::now();
            match crate::cli::all_agent_listings_kept(
                &mut connection,
                &app.root,
                Duration::from_millis(900),
                &mut cache,
            ) {
                Ok(listings) => {
                    let mut value = agent_snapshot(&connection, &listings, &mut last_listings);
                    refresh_unlisted_questions(&app.root, &listings, &mut value);
                    running.mark(&mut value);
                    let mut hub = app.hub.lock().unwrap();
                    if hub.agents != value {
                        hub.agents = value;
                        hub.bump();
                        // The sidebar reads agent states from the tree's own copy, so a changed
                        // state rebuilds the tree in this pass, not at the next 2 s refresh.
                        last_tree = None;
                    }
                }
                Err(err) => eprintln!("swarm serve: coordinator: {err}"),
            }
            let at = discovery::now();
            if last_tree.is_none_or(|last| at - last >= 2) {
                let (reply, _) = oneshot::channel();
                if app
                    .actions
                    .try_send(ActionJob {
                        action: Action::RefreshView,
                        reply,
                    })
                    .is_ok()
                {
                    last_tree = Some(at);
                }
            }
            // Notices stay unposted: `take_notices` marks rows posted, and only the native shell
            // that shows them may take them.
            let wake = app.wake_signal();
            drop(app);
            let wait = Duration::from_secs(1).saturating_sub(started.elapsed());
            super::wait_for_wake(&wake, wait);
        }
    });
    let weak = Arc::downgrade(app);
    std::thread::spawn(move || {
        let Some(app) = weak.upgrade() else {
            return;
        };
        let Ok(connection) = read_connection(&app.root) else {
            eprintln!("swarm serve: version database open failed");
            return;
        };
        drop(app);
        let mut last = None;
        loop {
            let Some(app) = weak.upgrade() else {
                break;
            };
            if app.stopped.load(Ordering::Relaxed) {
                break;
            }
            match connection.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0)) {
                Ok(version) => {
                    if last.is_some_and(|old| old != version) {
                        app.hub.lock().unwrap().bump();
                    }
                    last = Some(version);
                }
                Err(err) => eprintln!("swarm serve: data_version: {err}"),
            }
            drop(app);
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

fn has_pane_observation(listing: &crate::cli::AgentListOutput) -> bool {
    listing.agents.iter().any(|agent| agent.alive.is_some())
}

// A missed screen deadline must not hide a file-backed question or keep an answered
// card alive. Successful listings already read these requests during the same pass.
fn refresh_unlisted_questions(
    root: &Path,
    listings: &BTreeMap<String, crate::cli::AgentListOutput>,
    agents: &mut Value,
) {
    let Some(sessions) = agents.as_object_mut() else {
        return;
    };
    for (session, rows) in sessions {
        if listings.get(session).is_some_and(has_pane_observation) {
            continue;
        }
        let Some(rows) = rows.as_array_mut() else {
            continue;
        };

        let mut live = rows
            .iter_mut()
            .filter(|agent| agent["pane"].is_string() && agent["alive"] != false)
            .peekable();
        if live.peek().is_none() {
            continue;
        }

        let requests = match swarm::question::active_by_agent(root, session) {
            Ok(requests) => requests,
            Err(err) => {
                eprintln!("swarm serve: pending questions: {err}");
                continue;
            }
        };

        for agent in live {
            if let Some(request) = agent["id"].as_str().and_then(|id| requests.get(id)) {
                agent["prompt"] = json!(swarm::question::to_prompt(request));
            } else if agent["prompt"]["id"]
                .as_str()
                .is_some_and(|id| id.starts_with(swarm::question::PROMPT_ID_PREFIX))
            {
                agent["prompt"] = Value::Null;
            }
        }
    }
}

fn agent_snapshot(
    connection: &rusqlite::Connection,
    listings: &BTreeMap<String, crate::cli::AgentListOutput>,
    last_listings: &mut BTreeMap<String, Value>,
) -> Value {
    let mut agents = BTreeMap::new();
    // A failed listing keeps pane observations, while stored membership and state stay fresh.
    if let Ok(sessions) = swarm::store::sessions(connection) {
        let current: std::collections::BTreeSet<_> =
            sessions.iter().map(|session| session.id.as_str()).collect();
        last_listings.retain(|id, _| current.contains(id.as_str()));
        for session in sessions {
            let rows = if let Some(listing) = listings
                .get(&session.id)
                .filter(|listing| has_pane_observation(listing))
            {
                serde_json::to_value(&listing.agents)
                    .inspect(|rows| {
                        last_listings.insert(session.id.clone(), rows.clone());
                    })
                    .map_err(|err| Box::new(err) as Box<dyn std::error::Error>)
            } else {
                stored_agents(connection, &session.id).map(|mut rows| {
                    if let Some(previous) = last_listings.get(&session.id).and_then(Value::as_array)
                        && let Some(agents) = rows.as_array_mut()
                    {
                        for agent in agents {
                            if let Some(old) = previous.iter().find(|old| {
                                old["id"] == agent["id"] && old["pane"] == agent["pane"]
                            }) {
                                agent["alive"] = old["alive"].clone();
                                // A resolved listing state can differ from the stored hook state.
                                // A new hook state can also mean the CLI took its queue.
                                if agent["state_at_s"] == old["state_at_s"] {
                                    agent["state"] = old["state"].clone();
                                    agent["prompt"] = old["prompt"].clone();
                                    if !old["queue"].is_null() {
                                        agent["queue"] = old["queue"].clone();
                                    }
                                }
                            }
                        }
                    }
                    rows
                })
            };

            if let Ok(mut rows) = rows {
                for agent in rows.as_array_mut().into_iter().flatten() {
                    if swarm::agent_state::AgentState::from_wire(&agent["state"])
                        .as_ref()
                        .is_some_and(swarm::agent_state::AgentState::busy)
                        && agent["alive"].as_bool() != Some(false)
                        && let Some(id) = agent["id"].as_str()
                        && let Ok(Some(at)) = swarm::store::turn_at(connection, &session.id, id)
                    {
                        agent["turn_start_time_s"] = json!(at);
                    }

                    for (index, item) in agent
                        .get_mut("queue")
                        .and_then(Value::as_array_mut)
                        .into_iter()
                        .flatten()
                        .enumerate()
                    {
                        let (id, detail) = queue_wire::queue_labels(
                            index,
                            item["mode"].as_str().unwrap_or_default(),
                        );
                        item["id"] = json!(id);
                        item["detail"] = json!(detail);
                        item["images"] = json!(view::image_paths::image_paths(
                            item["text"].as_str().unwrap_or_default(),
                        ));
                        let tree = item["text"]
                            .as_str()
                            .and_then(|text| display::display_with_breaks(text).ok());
                        item["body"] = json!(display::body_mode(tree.as_ref()));
                        item["display"] = json!(tree);
                    }
                }
                agents.insert(session.id, rows);
            }
        }
    }
    json!(agents)
}

pub(super) fn stored_agents(
    connection: &rusqlite::Connection,
    session: &str,
) -> Result<Value, Box<dyn std::error::Error>> {
    let agents: Vec<_> = swarm::store::agents(connection, session)?
        .into_iter()
        .map(|row| swarm::bus::Agent::from_store(row, None))
        .collect();
    Ok(serde_json::to_value(agents)?)
}

#[cfg(test)]
#[path = "coordinator/tests.rs"]
mod tests;
