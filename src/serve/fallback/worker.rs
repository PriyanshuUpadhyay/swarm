//! Worker recovery stays in the original session and retains its inbox.

use super::*;

impl Failure {
    pub(super) async fn replace_worker(
        &self,
        app: &App,
        call: &CliCall,
        route: &Route,
        next: &Runner,
        seq: i64,
    ) -> Result<(), ApiError> {
        let listing = run_cli(app, call.args(&["agents", "--json"]), None).await?;
        let rows: Value =
            serde_json::from_str(&listing).map_err(|_| conflict("Invalid worker listing"))?;
        let row = rows["agents"]
            .as_array()
            .and_then(|agents| agents.iter().find(|a| a["id"] == self.agent))
            .ok_or_else(|| conflict("Worker no longer present"))?;
        self.check_current(row)?;

        const HISTORY_BYTES: u64 = 16 * 1024 * 1024;
        let log = stored_log(&app.root, &self.session, &self.agent, false)?;
        let context = match log {
            Some(log) => {
                if tokio::fs::metadata(&log.path)
                    .await
                    .map_err(|_| conflict("Cannot read worker log"))?
                    .len()
                    > HISTORY_BYTES
                {
                    return Err(conflict(
                        "Worker history exceeds 16 MiB; resume manually with the full log",
                    ));
                }

                handoff::chat_text(&recovery_rows(&log).await?)
            }
            None => None,
        };

        // A first-turn bridge failure can leave only a synthetic inbox wake in the log.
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
        run_cli(app, launch, None).await?;
        let pane =
            swarm::store::require_pane(&read_connection(&app.root)?, &self.session, &self.agent)?;
        if pane == self.pane {
            return Err(conflict("Worker pane was not replaced"));
        }

        reset_worker(app, &format!("{}:{}", self.session, self.agent));
        let marker = Route {
            runner: label(next),
            pane: pane.clone(),
            ..route.clone()
        };
        swarm::paths::write_atomic(
            &self.marker(&app.root, &self.session)?,
            &serde_json::to_string(&marker).map_err(|_| conflict("Invalid replacement route"))?,
        )?;

        let pending = |err: ApiError| {
            conflict(&format!(
                "{}. After checking the worker, resume manually with the saved handoff: {}",
                err.text(),
                file.display()
            ))
        };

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
