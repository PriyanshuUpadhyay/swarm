//! Profile failures observed by the app, not arbitrary transcript messages.
use super::*;
use crate::cli::ProfileRoute as Route;
use swarm::config::Runner;
use swarm::providers::Provider;
use swarm::usage::AgyQuota;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Failure {
    pub session: String,
    agent: String,
    pane: String,
    pub profile: String,
    runner: String,
    reason: &'static str,
    at: Option<i64>,
    digest: Option<String>,
    exhausted: Option<&'static str>,
}

impl Failure {
    fn detect(session: &str, row: &Value) -> Option<Self> {
        if row["alive"] != true
            || !row["prompt"].is_null()
            || row["queue"].as_array().is_some_and(|q| !q.is_empty())
        {
            return None;
        }

        let agent = row["id"].as_str()?;
        let live = swarm::bus::has_live_usage_limit(row);
        let reason = if live {
            "usage limit reached"
        } else {
            if row["state"] != "error"
                || !matches!(row["state_source"].as_str(), Some("hook" | "host"))
            {
                return None;
            }

            let detail = row["state_detail"].as_str()?;
            match row["provider"].as_str()? {
                "agy"
                    if detail.contains("ResourceExhausted")
                        && detail.contains("Individual quota reached") =>
                {
                    "AGY quota exhausted"
                }

                "pi" if row["model"].as_str()?.starts_with("claude-bridge/")
                    && detail
                        .strip_prefix("prompt-capture: no capture for this ")
                        .and_then(|s| s.split_once("-char system prompt"))
                        .is_some_and(|(n, _)| n.parse::<usize>().is_ok()) =>
                {
                    "Claude Bridge could not capture the system prompt"
                }

                "pi" if detail.starts_with("Claude rate limit (")
                    || detail.starts_with("You’ve hit your usage limit")
                    || detail.starts_with("You've hit your usage limit") =>
                {
                    "usage limit reached"
                }
                _ => return None,
            }
        };

        let exhausted = if row["provider"] == "agy" {
            AgyQuota::group(row["model"].as_str()?)
        } else {
            None
        };

        Some(Self {
            session: session.into(),
            agent: agent.into(),
            pane: row["pane"].as_str()?.into(),
            profile: row["profile"].as_str()?.into(),
            runner: row["runner"].as_str()?.into(),
            reason,
            at: row["state_at_s"].as_i64(),
            digest: if live {
                None
            } else {
                Some(crate::cli::failure_digest(row["state_detail"].as_str()?))
            },
            exhausted,
        })
    }

    pub(super) fn check_current(&self, row: &Value) -> Result<(), ApiError> {
        if Self::detect(&self.session, row).as_ref() != Some(self) {
            return Err(conflict("The failed turn changed before fallback"));
        }
        Ok(())
    }

    pub(super) fn prompt(&self, path: &Path) -> String {
        format!(
            "Swarm switched from {}: {}. Read the entire handoff at {}. Resume only the unfinished request. Check current progress first, preserve all constraints and approval gates, and do not repeat completed actions.",
            self.runner,
            self.reason,
            path.display()
        )
    }
}

fn conflict(message: &str) -> ApiError {
    error(StatusCode::CONFLICT, message)
}

#[derive(Default)]
pub(super) struct Attempts {
    seen: HashSet<Failure>,
    cursor: usize,
}

impl Attempts {
    pub(super) fn schedule(
        &mut self,
        app: &App,
        agents: &Value,
        listings: &BTreeMap<String, crate::cli::AgentListOutput>,
    ) {
        let mut pending = Vec::new();
        let mut current = HashSet::new();
        for (session, rows) in agents.as_object().into_iter().flatten() {
            let observed = listings
                .get(session)
                .is_some_and(|listing| listing.agents.iter().any(|agent| agent.alive.is_some()));
            if !observed {
                // The stored snapshot has no screen warnings. It cannot clear an attempt.
                current.extend(self.seen.iter().filter(|f| &f.session == session).cloned());
                continue;
            }

            for row in rows.as_array().into_iter().flatten() {
                if let Some(failure) = Failure::detect(session, row) {
                    if self.seen.contains(&failure) {
                        current.insert(failure);
                    } else {
                        pending.push(failure);
                    }
                }
            }
        }
        self.seen = current;
        self.submit(app, pending);
    }

    fn submit(&mut self, app: &App, mut pending: Vec<Failure>) {
        if pending.is_empty() {
            return;
        }
        // Bound filesystem work without letting one-off launches starve profile failures.
        const MARKERS_PER_PASS: usize = 8;
        let count = pending.len();
        pending.rotate_left(self.cursor % count);
        self.cursor = (self.cursor + MARKERS_PER_PASS) % count;

        for failure in pending.into_iter().take(MARKERS_PER_PASS) {
            if failure
                .marker(&app.root, &failure.session)
                .is_ok_and(|p| matches!(p.try_exists(), Ok(false)))
            {
                continue;
            }

            let (reply, _) = oneshot::channel();
            let job = ActionJob {
                action: Action::Recover(failure.clone()),
                reply,
            };
            if app.actions.try_send(job).is_err() {
                break;
            }
            self.seen.insert(failure);
        }
    }
}

fn label(runner: &Runner) -> String {
    let mut expanded = runner.clone();
    crate::cli::expand_pi_default(&mut expanded);
    expanded.label()
}

impl Route {
    fn next(&mut self, failure: &Failure) -> Result<Runner, ApiError> {
        let role = &failure.profile;
        let (config, _) = swarm::config::load().map_err(|e| conflict(&e))?;
        let profile = config.profile(role).map_err(|e| conflict(&e))?;
        if !profile.runners.iter().any(|r| label(r) == self.runner) {
            return Err(conflict("The failed runner is no longer in this profile"));
        }

        for runner in &profile.runners {
            if label(runner) == self.runner
                || (runner.provider == Provider::Agy
                    && failure.exhausted.is_some()
                    && failure.exhausted == AgyQuota::group(&runner.model))
            {
                self.tried.push(label(runner));
            }
        }

        let probe = crate::cli::Probe::new(&config, None);
        for runner in &profile.runners {
            if self.tried.contains(&label(runner)) {
                continue;
            }

            if failure.agent != "orchestrator"
                && crate::cli::replacement_runner(
                    profile,
                    runner.provider,
                    &runner.model,
                    &runner.effort,
                )
                .is_err()
            {
                eprintln!(
                    "swarm: {role}: skipped {}: ambiguous worker runner",
                    label(runner)
                );
                continue;
            }

            // The linked-chat launcher applies the provider's first permission settings
            // to a model override. Never silently give a later runner different access.
            if failure.agent == "orchestrator" {
                let mut launched = swarm::config::one_off(profile, runner.provider, &runner.model)
                    .map_err(|e| conflict(&e))?;
                launched.effort.clone_from(&runner.effort);
                if &launched != runner {
                    eprintln!(
                        "swarm: {role}: skipped {}: incompatible permissions",
                        runner.label()
                    );
                    continue;
                }
            }

            if let Some((_, reason)) = probe.check(runner) {
                eprintln!("swarm: {role}: skipped {}: {reason}", runner.label());
                continue;
            }
            return Ok(runner.clone());
        }
        Err(conflict("No eligible profile runner remains"))
    }
}

impl Failure {
    fn marker(&self, root: &Path, session: &str) -> Result<PathBuf, ApiError> {
        if crate::cli::valid_session_id(session).is_err()
            || !swarm::bus::valid_agent_id(&self.agent)
        {
            return Err(conflict("Invalid profile launch identity"));
        }
        Ok(root.join(format!("runs/{session}/{}.profile.json", self.agent)))
    }

    pub(super) async fn retire(&self, app: &App) -> Result<(), ApiError> {
        let path = self.marker(&app.root, &self.session)?;
        // Do not let a restart or archiving the successor replay an already dispatched turn.
        tokio::fs::remove_file(path)
            .await
            .map_err(|e| conflict(&format!("Could not retire failed turn: {e}")))
    }

    pub(super) async fn recover(self, app: &App) -> Result<Value, ApiError> {
        // Explicit model picks also record the role and runner. Only a matching profile
        // launch marker permits an automatic switch, even if the model names coincide.
        let result = self.switch(app).await;
        self.notice(app, &result);
        result.map(|_| Value::Null)
    }

    async fn switch(&self, app: &App) -> Result<(String, String), ApiError> {
        let path = self.marker(&app.root, &self.session)?;
        let bytes = tokio::fs::read(path)
            .await
            .map_err(|e| conflict(&format!("Cannot read profile launch: {e}")))?;
        let mut route: Route =
            serde_json::from_slice(&bytes).map_err(|_| conflict("Invalid profile launch"))?;
        if route.pane != self.pane || route.runner != self.runner {
            return Err(conflict("The profile launch changed before fallback"));
        }
        let call = current_source(app, &self.session)?;
        let failure = self.clone();

        let (route, next) =
            blocking(move || route.next(&failure).map(|next| (route, next))).await??;
        let session = if self.agent == "orchestrator" {
            let body = ContinueChat {
                old_session: self.session.clone(),
                provider: next.provider.into(),
                model: Some(next.model.clone()),
                effort: Some(next.effort.clone()),
                account: None,
                carry: Carry::File,
                recovery: Some(self.clone()),
            };

            register_continue(app, &body)?;
            let started = execute_continue(app, body).await?;
            started["session"]
                .as_str()
                .ok_or_else(|| conflict("No continuation session"))?
                .to_owned()
        } else {
            tokio::time::timeout(
                Duration::from_secs(90),
                self.replace_worker(app, &call, &route, &next),
            )
            .await
            .map_err(|_| {
                conflict("Worker fallback timed out; check the worker before retrying")
            })??;

            return Ok((self.session.clone(), label(&next)));
        };

        let db = read_connection(&app.root)?;
        let pane = swarm::store::require_pane(&db, &session, &self.agent)?;
        let marker = Route {
            runner: label(&next),
            pane,
            ..route
        };
        swarm::paths::write_atomic(
            &self.marker(&app.root, &session)?,
            &json!(marker).to_string(),
        )?;
        Ok((session, label(&next)))
    }

    fn notice(&self, app: &App, result: &Result<(String, String), ApiError>) {
        let (session, message) = match result {
            Ok((id, label)) => (
                Some(id),
                format!("{}: {}. Switched to {label}.", self.agent, self.reason),
            ),
            Err(err) => (
                None,
                format!(
                    "{}: {}. Fallback failed: {}",
                    self.agent,
                    self.reason,
                    err.text()
                ),
            ),
        };

        eprintln!("swarm: {}: {message}", self.session);
        app.hub.lock().unwrap().publish(Frame::new(
            "handoff",
            json!({
                "old_session":self.session, "session":session, "fallback":message
            }),
            None,
        ));
    }
}

mod worker;

pub(super) async fn wait_ready(
    app: &App,
    call: &CliCall,
    agent: &str,
    pane: &str,
) -> Result<(), ApiError> {
    tokio::time::timeout(Duration::from_secs(30), async {
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let listing = run_cli(app, call.args(&["agents", "--json"]), None).await?;
            let rows: Value =
                serde_json::from_str(&listing).map_err(|_| conflict("Invalid runner listing"))?;
            let row = rows["agents"]
                .as_array()
                .and_then(|a| a.iter().find(|r| r["id"] == agent))
                .ok_or_else(|| conflict("Replacement runner is missing"))?;

            if row["pane"] != pane
                || row["alive"] != true
                || !row["prompt"].is_null()
                || row["queue"].as_array().is_some_and(|q| !q.is_empty())
                || swarm::bus::has_live_usage_limit(row)
            {
                return Err(conflict(
                    "Replacement changed or needs owner input; handoff not sent",
                ));
            }

            if row["state"] == "done" {
                return Ok(());
            }
        }
    })
    .await
    .map_err(|_| conflict("Replacement not ready; handoff not sent"))?
}

impl Failure {
    pub(super) fn check_chair(&self, app: &App, row: &Value) -> Result<(), ApiError> {
        self.check_current(row)?;
        current_source(app, &self.session)?;
        let db = read_connection(&app.root)?;
        let pending: bool = db.query_row(
            "SELECT EXISTS(SELECT 1 FROM agent WHERE session_id=?1 AND id<>?2 AND pane_id IS NOT NULL)
                OR EXISTS(SELECT 1 FROM message AS m WHERE m.session_id=?1 AND m.recipient_id=?2
                    AND NOT EXISTS(SELECT 1 FROM read_mark WHERE session_id=?1 AND message_seq=m.seq AND agent_id=?2))",
            (&self.session, &self.agent), |row| row.get(0))?;

        if pending {
            return Err(conflict(
                "Workers or unread replies remain in this chat. Resume here to keep them connected.",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recover_terminal_profile_failures_not_transient_errors_or_pending_questions() {
        let mut row = json!({"id":"orchestrator", "alive":true, "pane":"pty:1", "profile":"chat",
            "provider":"agy", "model":"gemini-4-neon-high", "runner":"agy/gemini-4-neon-high/high",
            "state":"error", "state_source":"hook", "state_detail":
            "generating and executing: transport error (ResourceExhausted, HTTP 429): Individual quota reached. Resets in 25h."});
        assert!(Failure::detect("session", &row).is_some());
        row["state_detail"] = json!("HTTP 429: temporarily busy");
        assert!(Failure::detect("session", &row).is_none());

        row["provider"] = json!("pi");
        row["model"] = json!("claude-bridge/claude-sonnet-5-5");
        row["runner"] = json!("pi/claude-bridge/claude-sonnet-5-5/high");
        row["state_detail"] = json!("prompt-capture: refusing to send this prompt");
        assert!(Failure::detect("session", &row).is_none());
        row["state_detail"] = json!(
            "prompt-capture: no capture for this 29952-char system prompt, and it embeds none of the 1 known."
        );
        assert!(Failure::detect("session", &row).is_some());
        row["prompt"] = json!({"question":"Continue?"});
        assert!(Failure::detect("session", &row).is_none());
    }
}
