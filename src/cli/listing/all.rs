//! List the agents of every session at once.

use super::*;

impl ListingCache {
    pub(super) fn pi_log(&mut self, id: String) -> Option<String> {
        let (at, path) = self.pi_logs.entry(id).or_insert_with_key(|id| {
            let path = pi_chair_log(id).map(|p| p.to_string_lossy().into_owned());
            (std::time::Instant::now(), path)
        });
        if path.is_some() {
            *at = std::time::Instant::now();
        }
        path.clone()
    }
}

pub(crate) fn all_agent_listings(
    connection: &mut rusqlite::Connection,
    root: &std::path::Path,
    budget: std::time::Duration,
) -> Result<std::collections::BTreeMap<String, AgentListOutput>, Box<dyn std::error::Error>> {
    all_agent_listings_kept(connection, root, budget, &mut ListingCache::default())
}

/// Two normal coordinator ticks. Rapid wakeups must not each scan all Pi sessions.
const PI_LOG_RECHECK: std::time::Duration = std::time::Duration::from_secs(2);

/// `all_agent_listings` for a caller that lists again and again, so an idle pane keeps its last
/// screen read in `cache`.
pub(crate) fn all_agent_listings_kept(
    connection: &mut rusqlite::Connection,
    root: &std::path::Path,
    budget: std::time::Duration,
    cache: &mut ListingCache,
) -> Result<std::collections::BTreeMap<String, AgentListOutput>, Box<dyn std::error::Error>> {
    let mut listings = std::collections::BTreeMap::new();
    let deadline = std::time::Instant::now() + budget;

    // Expire misses and inactive panes. Only a hit refreshes its timestamp.
    cache.pi_logs.retain(|_, (at, path)| {
        at.elapsed() < PI_LOG_RECHECK
            && path
                .as_deref()
                .is_none_or(|p| std::path::Path::new(p).is_file())
    });

    let mut sessions = Vec::new();

    for session in swarm::store::sessions(connection)? {
        if let Some(name) = session
            .adapter
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
        {
            if !swarm::adapter::exists(root, name) {
                listings.insert(session.id.clone(), ended_listing(connection, &session.id)?);
            } else if session.agents > 0 {
                sessions.push(session);
            }
        }
    }

    fn adapter_of(session: &swarm::store::SessionRow) -> &str {
        session.adapter.as_deref().expect("filtered adapter").trim()
    }

    // Every shipped adapter's `list` names all panes, not one session's, so each distinct adapter
    // loads and lists once, with the env of the first session that uses it. A load error or
    // expired deadline leaves those sessions out.
    type AdapterEntry = Result<(swarm::adapter::Adapter, Option<String>), String>;
    let mut pane_lists: Vec<(&str, AdapterEntry)> = Vec::new();
    for session in &sessions {
        if !pane_lists
            .iter()
            .any(|(name, _)| *name == adapter_of(session))
        {
            pane_lists.push((adapter_of(session), Err(String::new())));
        }
    }

    let adapters = pane_lists.len();
    for (index, (name, entry)) in pane_lists.iter_mut().enumerate() {
        let first = sessions
            .iter()
            .find(|s| adapter_of(s) == *name)
            .expect("listed adapter");
        let loaded = match swarm::adapter::load(root, name) {
            Ok(adapter) => adapter,
            Err(error) => {
                *entry = Err(error.to_string());
                continue;
            }
        };

        // A list that failed recently counts as failed again, as if it ran.
        if cache
            .failed_lists
            .get(*name)
            .is_some_and(|at| at.elapsed() < LIST_RETRY)
        {
            *entry = Ok((loaded, None));
            continue;
        }

        let mut list_adapter = loaded.clone();
        list_adapter.session_id = Some(first.id.clone());
        let now = std::time::Instant::now();
        list_adapter.deadline =
            Some(now + deadline.saturating_duration_since(now) / (adapters - index) as u32);
        let result = list_adapter.run("list", &[]);

        *entry = match pane_list_result(&list_adapter, result) {
            Ok(None) => {
                cache
                    .failed_lists
                    .insert(name.to_string(), std::time::Instant::now());
                Ok((loaded, None))
            }
            Ok(Some(panes)) => {
                cache.failed_lists.remove(*name);
                Ok((loaded, Some(panes)))
            }

            Err(error) => {
                cache.failed_lists.remove(*name);
                Err(error.to_string())
            }
        };
    }

    let entry_of = |session: &swarm::store::SessionRow| {
        &pane_lists
            .iter()
            .find(|(name, _)| *name == adapter_of(session))
            .expect("listed adapter")
            .1
    };

    // Only a session with a live pane reads its screen, so live sessions run first and share the
    // remaining budget ahead of dead sessions. A failed pane list reads no screen.
    let mut live = Vec::with_capacity(sessions.len());
    for session in &sessions {
        let rows = swarm::store::agents(connection, &session.id)?;
        live.push(match entry_of(session) {
            Ok((_, Some(panes))) => rows.iter().any(|row| {
                row.pane
                    .as_deref()
                    .is_some_and(|pane| swarm::adapter::listing_has_pane(panes, pane))
            }),
            Ok((_, None)) | Err(_) => false,
        });
    }

    let mut order: Vec<usize> = (0..sessions.len()).collect();
    order.sort_by_key(|&index| !live[index]);
    let mut live_left = live.iter().filter(|is_live| **is_live).count();
    let mut dead_left = sessions.len() - live_left;

    for index in order {
        let session = &sessions[index];
        let sharers = if live[index] {
            let count = live_left;
            live_left -= 1;
            count
        } else {
            let count = dead_left;
            dead_left -= 1;
            count
        };

        let listing = match entry_of(session) {
            Ok((loaded, panes)) => {
                let mut adapter = loaded.clone();
                adapter.session_id = Some(session.id.clone());
                let now = std::time::Instant::now();
                adapter.deadline =
                    Some(now + deadline.saturating_duration_since(now) / sharers as u32);

                list_agents_from(
                    connection,
                    root,
                    &session.id,
                    &adapter,
                    panes.clone(),
                    cache,
                )
            }
            Err(error) => Err(error.clone().into()),
        };

        match listing {
            Ok(listing) => {
                listings.insert(session.id.clone(), listing);
            }
            Err(error) => eprintln!("swarm: {}: {error}", session.id),
        }
    }

    cache.screens.retain(|(adapter, pane, _), _| {
        pane_lists.iter().any(|(name, entry)| {
            name == adapter
                && matches!(entry, Ok((_, Some(list))) if swarm::adapter::listing_has_pane(list, pane))
        })
    });
    Ok(listings)
}
