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
        let mut failures = fallback::Attempts::default();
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
                    let mut value =
                        coordinator_snapshot(&app.root, &connection, &listings, &mut last_listings);
                    running.mark(&mut value);
                    failures.schedule(&app, &connection, &value, &listings);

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
        let mut gate = BumpGate::default();

        loop {
            let Some(app) = weak.upgrade() else {
                break;
            };
            if app.stopped.load(Ordering::Relaxed) {
                break;
            }

            let mut changed = false;
            match connection.query_row("PRAGMA data_version", [], |row| row.get::<_, i64>(0)) {
                Ok(version) => {
                    changed = last.is_some_and(|old| old != version);
                    last = Some(version);
                }
                Err(err) => eprintln!("swarm serve: data_version: {err}"),
            }

            if gate.take(changed, std::time::Instant::now()) {
                app.hub.lock().unwrap().bump();
            }

            drop(app);
            std::thread::sleep(Duration::from_millis(200));
        }
    });
}

/// Spaces database-change bumps at least a second apart. Each bump makes every page refetch the
/// snapshot and the tree, and status hooks can write several times a second. A change inside the
/// second is held, not dropped, and goes out when the second ends.
#[derive(Default)]
struct BumpGate {
    last: Option<std::time::Instant>,
    pending: bool,
}

impl BumpGate {
    fn take(&mut self, changed: bool, now: std::time::Instant) -> bool {
        self.pending |= changed;
        if !self.pending
            || self
                .last
                .is_some_and(|last| now.duration_since(last) < Duration::from_secs(1))
        {
            return false;
        }
        self.pending = false;
        self.last = Some(now);
        true
    }
}

fn has_pane_observation(listing: &crate::cli::AgentListOutput) -> bool {
    listing.agents.iter().any(|agent| agent.alive.is_some())
}

// A failed pane list can still carry saved questions. Only a missing listing
// (for example, a screen timeout) needs another read of the request directory.
fn fallback_prompts(
    root: &Path,
    session: &str,
    listing: Option<&crate::cli::AgentListOutput>,
) -> Result<HashMap<String, Value>, Box<dyn std::error::Error>> {
    if let Some(listing) = listing {
        let mut prompts = HashMap::new();
        for agent in &listing.agents {
            if let Some(prompt) = &agent.prompt
                && prompt.id.starts_with(swarm::question::PROMPT_ID_PREFIX)
            {
                prompts.insert(agent.id.clone(), json!(prompt));
            }
        }
        return Ok(prompts);
    }

    Ok(swarm::question::active_by_agent(root, session)?
        .into_iter()
        .map(|(id, request)| (id, json!(swarm::question::to_prompt(&request))))
        .collect())
}

fn coordinator_snapshot(
    root: &Path,
    connection: &rusqlite::Connection,
    listings: &BTreeMap<String, crate::cli::AgentListOutput>,
    last_listings: &mut BTreeMap<String, Value>,
) -> Value {
    let mut value = agent_snapshot(connection, listings, last_listings);
    for (session, rows) in value.as_object_mut().into_iter().flatten() {
        let listing = listings.get(session);
        if listing.is_some_and(has_pane_observation) {
            continue;
        }
        let Some(rows) = rows.as_array_mut().filter(|rows| !rows.is_empty()) else {
            continue;
        };

        let mut prompts = match fallback_prompts(root, session, listing) {
            Ok(prompts) => prompts,
            Err(err) => {
                eprintln!("swarm serve: pending questions: {err}");
                continue;
            }
        };
        for agent in rows {
            let prompt = agent["id"].as_str().and_then(|id| prompts.remove(id));
            apply_saved_prompt(agent, prompt);
        }
    }
    value
}

fn apply_saved_prompt(agent: &mut Value, prompt: Option<Value>) {
    if let Some(prompt) = prompt {
        // A live request can outlast a cached negative pane observation. It does
        // not prove the pane is open, so report unknown until the next good list.
        if agent["alive"] == false {
            agent["alive"] = Value::Null;
        }
        agent["state"] = json!("blocked");
        agent["state_kind"] = json!("question");
        agent["state_detail"] = Value::Null;
        agent["prompt"] = prompt;
    } else if agent["prompt"]["id"]
        .as_str()
        .is_some_and(|id| id.starts_with(swarm::question::PROMPT_ID_PREFIX))
    {
        agent["prompt"] = Value::Null;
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

                                // A discovered Pi log survives hook state changes.
                                if agent["provider"] == "pi"
                                    && old["provider"] == "pi"
                                    && old["alive"] == true
                                    && agent["created_at"] == old["created_at"]
                                    && agent["log"].as_str().is_none_or(str::is_empty)
                                    && let Some(log) = old["log"].as_str()
                                    && Path::new(log).is_file()
                                {
                                    agent["log"] = old["log"].clone();
                                }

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
