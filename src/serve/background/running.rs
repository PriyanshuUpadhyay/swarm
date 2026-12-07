//! Running background task counts for the agent loop, so a chat whose turn is done shows working
//! while a task it started still runs.

use super::*;

/// Whether a task still runs. A log can miss a task's end: a Claude output file can go, and a Pi
/// process with `onSuccess: "ignore"` writes no notice. So each call checks the file or the Pi
/// process group again.
pub(super) fn still_running(task: &Task) -> bool {
    task.status == "running"
        && task.output.as_ref().is_none_or(|path| path.is_file())
        && task
            .pid
            .is_none_or(|pid| unsafe { libc::kill(-pid, 0) } == 0)
}

/// The background tasks of each log the agent loop has read, with the log's length and change
/// time, so an idle agent's log is read again only after it changes.
#[derive(Default)]
pub(in super::super) struct RunningTasks {
    logs: HashMap<PathBuf, (u64, Option<std::time::SystemTime>, Vec<Task>)>,
}

impl RunningTasks {
    /// Sets `background` to the running task count on each live agent whose turn is done, so
    /// the sidebar and tabs show its chat as working (`AgentStatus::agent`).
    pub(in super::super) fn mark(&mut self, sessions: &mut Value) {
        let mut seen = HashSet::new();
        let agents = sessions
            .as_object_mut()
            .into_iter()
            .flat_map(|map| map.values_mut())
            .filter_map(Value::as_array_mut)
            .flatten()
            .filter(|agent| agent["alive"] == true);
        for agent in agents {
            if tree::AgentStatus::agent(agent) != tree::AgentStatus::Done {
                continue;
            }
            let Some(read) = agent["provider"]
                .as_str()
                .and_then(Provider::parse)
                .map(reader)
            else {
                continue;
            };
            let (Some(id), Some(log)) = (
                agent["id"].as_str(),
                agent["log"].as_str().filter(|log| !log.is_empty()),
            ) else {
                continue;
            };
            let log = PathBuf::from(log);
            let Ok(meta) = std::fs::metadata(&log) else {
                continue;
            };
            let stamp = (meta.len(), meta.modified().ok());
            let kept = self
                .logs
                .get(&log)
                .filter(|(len, at, _)| (*len, *at) == stamp);
            let running = match kept {
                Some((_, _, tasks)) => tasks.iter().filter(|t| still_running(t)).count(),
                None => {
                    let text = std::fs::read_to_string(&log).unwrap_or_default();
                    let tasks = read(id, &text);
                    let running = tasks.iter().filter(|t| still_running(t)).count();
                    self.logs.insert(log.clone(), (stamp.0, stamp.1, tasks));
                    running
                }
            };
            seen.insert(log);
            if running > 0 {
                agent["background"] = json!(running);
            }
        }
        self.logs.retain(|log, _| seen.contains(log));
    }
}

#[cfg(test)]
#[path = "running/tests.rs"]
mod tests;
