//! Profile failures observed by the app, not arbitrary transcript messages.
use super::*;
use swarm::config::Runner;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct Failure {
    pub session: String,
    agent: String,
    pane: String,
    pub profile: String,
    runner: String,
    reason: &'static str,
    at: Option<i64>,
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
        let reason = if agent == "orchestrator" && swarm::bus::has_live_usage_limit(row) {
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
        Some(Self {
            session: session.into(),
            agent: agent.into(),
            pane: row["pane"].as_str()?.into(),
            profile: row["profile"].as_str()?.into(),
            runner: row["runner"].as_str()?.into(),
            reason,
            at: row["state_at_s"].as_i64(),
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

/// Submit once per observed failure. A full queue leaves it eligible on the next pass.
pub(super) fn schedule(app: &App, agents: &Value, seen: &mut HashSet<Failure>) {
    let mut current = HashSet::new();
    for (session, rows) in agents.as_object().into_iter().flatten() {
        for row in rows.as_array().into_iter().flatten() {
            let Some(failure) = Failure::detect(session, row) else {
                continue;
            };
            if !seen.contains(&failure) {
                let (reply, _) = oneshot::channel();
                if app
                    .actions
                    .try_send(ActionJob {
                        action: Action::Recover(failure.clone()),
                        reply,
                    })
                    .is_err()
                {
                    continue;
                }
            }
            current.insert(failure);
        }
    }
    *seen = current;
}

#[derive(Deserialize, serde::Serialize)]
struct Route {
    pane: String,
    runner: String,
    cwd: PathBuf,
    #[serde(default)]
    tried: Vec<String>,
}

impl Route {
    fn next(&mut self, failure: &Failure) -> Result<Runner, ApiError> {
        let role = &failure.profile;
        let (config, _) = swarm::config::load().map_err(|e| conflict(&e))?;
        let profile = config.profile(role).map_err(|e| conflict(&e))?;
        if !profile.runners.iter().any(|r| r.label() == self.runner) {
            return Err(conflict("The failed runner is no longer in this profile"));
        }
        self.tried.push(self.runner.clone());
        let probe = crate::cli::Probe::new(&config, None);
        for runner in &profile.runners {
            if self.tried.contains(&runner.label()) {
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

    pub(super) async fn recover(self, app: &App) -> Result<Value, ApiError> {
        // Explicit model picks also record the role and runner. Only a matching profile
        // launch marker permits an automatic switch, even if the model names coincide.
        let path = self.marker(&app.root, &self.session)?;
        let Ok(bytes) = tokio::fs::read(path).await else {
            return Ok(Value::Null);
        };
        let mut route: Route =
            serde_json::from_slice(&bytes).map_err(|_| conflict("Invalid profile launch"))?;
        if route.pane != self.pane || route.runner != self.runner {
            return Ok(Value::Null);
        }
        let call = current_source(app, &self.session)?;
        let failure = self.clone();
        let result = async {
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
                self.replace_worker(app, &call, &route, &next).await?;
                self.session.clone()
            };
            let db = read_connection(&app.root)?;
            let pane = swarm::store::require_pane(&db, &session, &self.agent)?;
            let marker = Route {
                runner: next.label(),
                pane,
                ..route
            };
            swarm::paths::write_atomic(
                &self.marker(&app.root, &session)?,
                &json!(marker).to_string(),
            )?;
            Ok::<_, ApiError>((session, next.label()))
        }
        .await;
        let (session, message) = match &result {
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
        result.map(|_| Value::Null)
    }

    async fn replace_worker(
        &self,
        app: &App,
        call: &CliCall,
        route: &Route,
        next: &Runner,
    ) -> Result<(), ApiError> {
        let listing = run_cli(app, call.args(&["agents", "--json"]), None).await?;
        let rows: Value =
            serde_json::from_str(&listing).map_err(|_| conflict("Invalid worker listing"))?;
        let row = rows["agents"]
            .as_array()
            .and_then(|agents| agents.iter().find(|a| a["id"] == self.agent))
            .ok_or_else(|| conflict("Worker no longer present"))?;
        self.check_current(row)?;
        let log = resolve_log_if_present(&app.root, &self.session, &self.agent)?;
        let context = match log {
            Some(log) => handoff::chat_text(&read_handoff_log(&log).await?),
            None => None,
        };
        // A first-turn bridge failure can leave only a synthetic inbox wake in the log.
        let ask = read_connection(&app.root)?.query_row(
            "SELECT body_path FROM message WHERE session_id = ?1 AND recipient_id = ?2 AND sender_id = 'orchestrator' AND kind = 'ask' ORDER BY seq DESC LIMIT 1",
            (&self.session, &self.agent), |row| row.get::<_, String>(0),
        ).optional()?;
        if context.is_none() && ask.is_none() {
            return Err(conflict("No worker handoff or assignment is available"));
        }
        let mut text = context.unwrap_or_default();
        if let Some(path) = ask {
            text.push_str(&format!(
                "\n\nRead the latest chair assignment at {} and check swarm inbox before resuming.",
                app.root.join(path).display()
            ));
        }
        let key = format!("{}-{}-{}", self.session, self.agent, route.tried.len());
        let file = chat_file(app, &key, text).await?;
        let cwd = route
            .cwd
            .to_str()
            .ok_or_else(|| conflict("Invalid worker folder"))?;
        let launch = call.args(&[
            "launch",
            &self.agent,
            &self.profile,
            "--replace-failed-pane",
            &self.pane,
            "--cwd",
            cwd,
            "--provider",
            next.provider.id(),
            "--model",
            &next.model,
            "--effort",
            &next.effort,
        ]);
        run_cli(app, launch, None).await?;
        run_cli(
            app,
            call.args(&["type", &self.agent]),
            Some(self.prompt(&file)),
        )
        .await?;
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
