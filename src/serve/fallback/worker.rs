//! Worker recovery stays in the original session and retains its inbox.

use super::*;

/// The outer deadline can interrupt launch after commit, or delivery after Enter.
#[derive(Default)]
pub(super) struct Attempt {
    file: Option<PathBuf>,
    launching: Option<Route>,
}

impl Attempt {
    pub(super) fn timeout(self, app: &App, failure: &Failure) -> ApiError {
        let Some(file) = self.file else {
            return conflict("Recovery timed out. Check the chat before retrying.");
        };
        if let Some(route) = self.launching
            && let Err(err) = failure.reconcile_worker(app, route)
        {
            eprintln!(
                "swarm: cannot reconcile timed-out replacement: {}",
                err.text()
            );
        }
        conflict(&format!(
            "Recovery timed out. Check the worker before retrying; delivery is uncertain. Saved handoff: {}",
            file.display()
        ))
    }
}

impl Failure {
    fn reconcile_worker(&self, app: &App, mut marker: Route) -> Result<Option<String>, ApiError> {
        let installed = swarm::store::agents(&read_connection(&app.root)?, &self.session)?
            .into_iter()
            .find(|row| row.id == self.agent)
            .ok_or_else(|| conflict("Worker disappeared during replacement"))?;
        if installed.pane.as_ref() == Some(&self.pane) {
            return Ok(None);
        }

        reset_worker(app, &format!("{}:{}", self.session, self.agent));
        let pane = installed
            .pane
            .ok_or_else(|| conflict("Replacement exited"))?;
        if installed.runner.as_ref() != Some(&marker.runner)
            || installed.profile.as_ref() != Some(&self.profile)
            || !crate::cli::handoff_held(&app.root, &self.session, &self.agent, &pane)
        {
            return Err(conflict("Another launch changed the worker"));
        }

        marker.pane.clone_from(&pane);
        swarm::paths::write_atomic(
            &self.marker(&app.root, &self.session)?,
            &serde_json::to_string(&marker).map_err(|_| conflict("Invalid replacement route"))?,
        )?;
        Ok(Some(pane))
    }

    pub(super) async fn replace_worker(
        &self,
        app: &App,
        call: &CliCall,
        route: &Route,
        next: &Runner,
        seq: i64,
        attempt: &mut Attempt,
    ) -> Result<(), ApiError> {
        let listing = run_cli(app, call.args(&["agents", "--json", "--for-switch"]), None).await?;
        let rows: Value =
            serde_json::from_str(&listing).map_err(|_| conflict("Invalid worker listing"))?;
        let row = rows["agents"]
            .as_array()
            .and_then(|agents| agents.iter().find(|a| a["id"] == self.agent))
            .ok_or_else(|| conflict("Worker no longer present"))?;
        self.check_current(row)?;

        let log = stored_log(&app.root, &self.session, &self.agent, false)?;
        let (context, digest) = match log {
            Some(log) => {
                let mut remaining = crate::cli::HANDOFF_HISTORY_BYTES;
                let (rows, digest) = recovery_rows(&log, &mut remaining).await?;
                (handoff::chat_text(&rows), digest)
            }
            None => (None, crate::cli::WORKER_LOG_ABSENT.to_owned()),
        };

        // A first-turn bridge failure can leave only a synthetic inbox wake in the log.
        if swarm::store::answered(&read_connection(&app.root)?, &self.session, &self.agent)? {
            return Err(conflict(
                "The worker already sent its summary. Check the reply before assigning more work.",
            ));
        }
        let pending: bool = read_connection(&app.root)?.query_row(
            "SELECT EXISTS(SELECT 1 FROM message m WHERE session_id=?1 AND recipient_id=?2
             AND NOT EXISTS(SELECT 1 FROM read_mark WHERE session_id=?1 AND message_seq=m.seq AND agent_id=?2))",
            (&self.session, &self.agent), |row| row.get(0),
        )?;
        if context.is_none() && !pending {
            return Err(conflict("No worker handoff or assignment is available"));
        }

        let mut text = context.unwrap_or_default();
        if pending {
            text.push_str(
                "\n\nCheck swarm inbox for pending messages. Do not replay completed assignments.",
            );
        }
        let key = format!("{}-{}-{}", self.session, self.agent, route.tried.len());
        let file = chat_file(app, &key, text).await?;
        let cwd = route
            .cwd
            .to_str()
            .ok_or_else(|| conflict("Invalid worker folder"))?;

        let at = self
            .at
            .ok_or_else(|| conflict("No worker failure timestamp"))?;

        let mut launch = call.args(&[
            "launch",
            &self.agent,
            &self.profile,
            "--replace-failed-pane",
            &self.pane,
            "--failed-log-sha256",
            &digest,
            "--failed-seq",
            &seq.to_string(),
            "--failed-at",
            &at.to_string(),
            "--cwd",
            cwd,
        ]);

        launch.args.extend(
            [
                "--provider",
                next.provider.id(),
                "--model",
                next.model.as_str(),
                "--effort",
                next.effort.as_str(),
            ]
            .map(str::to_owned),
        );

        if let Some(digest) = &self.digest {
            launch
                .args
                .extend(["--failed-detail-sha256".to_owned(), digest.clone()]);
        }
        let pending = |err: ApiError| {
            conflict(&format!(
                "{}. After checking the worker, resume manually with the saved handoff: {}",
                err.text(),
                file.display()
            ))
        };

        // A failed close can follow a successful swap. Reconcile before reporting it.
        let marker = Route {
            runner: label(next),
            ..route.clone()
        };
        attempt.file = Some(file.clone());
        attempt.launching = Some(marker.clone());
        let launched = run_cli(app, launch, None).await;
        attempt.launching = None;
        let Some(pane) = self.reconcile_worker(app, marker).map_err(pending)? else {
            launched?;
            return Err(conflict("Worker pane was not replaced"));
        };
        launched.map_err(pending)?;

        wait_ready(app, call, &self.agent, &pane)
            .await
            .map_err(pending)?;
        run_cli(
            app,
            call.args(&["type", &self.agent, "--handoff-pane", &pane]),
            Some(self.prompt(&file)),
        )
        .await
        .map_err(pending)?;
        Ok(())
    }
}

fn reset_worker(app: &App, key: &str) {
    let mut hub = app.hub.lock().unwrap();
    hub.transcript_reads.remove(key);
    if let Some(old) = hub.followers.remove(key) {
        let _ = old.stop.send(true);
        hub.retiring.insert(key.to_owned(), old.done);
    }
    hub.row_cache.retain(|(cached, _)| cached != key);

    for client in hub
        .streams
        .values_mut()
        .filter(|c| c.keys.contains_key(key))
    {
        client
            .queue
            .retain(|frame| frame.key.as_deref() != Some(key));
        client.push(Frame::new("reset", json!({"key":key}), Some(key)));
    }
}
