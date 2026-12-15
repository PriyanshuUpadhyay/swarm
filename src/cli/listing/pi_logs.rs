//! Discover unreported Pi transcripts without changing the row checked by worker replacement.

use super::*;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Keep rapid wakeups from repeating a search before Pi creates its file.
const PI_LOG_RECHECK: Duration = Duration::from_secs(2);

impl ListingCache {
    /// Search once per sessions directory, after all panes have had their screen reads.
    pub(super) fn discover_pi_logs<'a>(
        &mut self,
        root: &Path,
        listings: impl IntoIterator<Item = (&'a str, &'a mut AgentListOutput)>,
        deadline: Option<Instant>,
    ) {
        self.pi_logs
            .retain(|_, (at, _)| at.elapsed() < PI_LOG_RECHECK);

        let mut pending: HashMap<PathBuf, HashMap<String, &mut Option<String>>> = HashMap::new();
        for (session, listing) in listings {
            for agent in &mut listing.agents {
                let Some(pane) = unreported_pi_pane(agent) else {
                    continue;
                };
                if deadline.is_some_and(|end| Instant::now() >= end) {
                    return;
                }
                let id = pi_worker_id(root, session, &agent.id, pane);

                if let Some((at, path)) = self.pi_logs.get_mut(&id) {
                    let Some(file) = path else { continue };
                    if Path::new(file).is_file() {
                        *at = Instant::now();
                        agent.log = Some(file.clone());
                        continue;
                    }
                }

                if let Some(path) = pi_session_file(&id) {
                    agent.log = Some(path.to_string_lossy().into_owned());
                } else if let Some(dir) = pi_worker_sessions(root, session, &agent.id, pane) {
                    pending.entry(dir).or_default().insert(id, &mut agent.log);
                }
            }
        }

        for (dir, mut wanted) in pending {
            if deadline.is_some_and(|end| Instant::now() >= end) {
                break;
            }

            for path in pi_session_files(&dir, deadline) {
                if let Some(id) = pi_file_id(&path)
                    && let Some(slot) = wanted.get_mut(id)
                    && path.is_file()
                {
                    let log = path.to_string_lossy().into_owned();
                    **slot = Some(log.clone());
                    self.pi_logs
                        .insert(id.to_owned(), (Instant::now(), Some(log)));

                    wanted.remove(id);
                    if wanted.is_empty() {
                        break;
                    }
                }
            }

            // A partial walk says nothing about the remaining ids.
            if deadline.is_none_or(|end| Instant::now() < end) {
                for id in wanted.into_keys() {
                    self.pi_logs.insert(id, (Instant::now(), None));
                }
            }
        }
    }
}

fn unreported_pi_pane(agent: &swarm::bus::Agent) -> Option<&str> {
    if agent.alive != Some(true)
        || agent.id == "orchestrator"
        || agent.role == "orchestrator"
        || agent.provider.as_ref()?.known()? != Provider::Pi
        || agent.log.as_deref().is_some_and(|path| !path.is_empty())
    {
        return None;
    }
    agent.pane.as_deref()
}
