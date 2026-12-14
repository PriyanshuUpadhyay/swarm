//! Server continue chat.

use super::*;
use swarm::agent_state::AgentState;
use swarm::providers::{Provider, StoredProvider};

mod carry;
use carry::prepare_carry;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ContinueChat {
    pub(super) old_session: String,
    /// The browser can retry before the previous request and its stream frames arrive.
    pub(super) attempt: Option<String>,
    pub(super) provider: StoredProvider,
    pub(super) model: Option<String>,
    pub(super) account: Option<String>,
    /// Absent keeps the profile's effort for that CLI.
    pub(super) effort: Option<String>,
    #[serde(default)]
    pub(super) carry: Carry,
    /// Only the coordinator can authorize a handoff from a failed turn.
    #[serde(skip)]
    pub(super) recovery: Option<fallback::Failure>,
}
/// What a switch keeps (ADR 0110). New values may appear.
#[derive(Clone, Copy, Default, Deserialize, serde::Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Carry {
    /// The same chat and CLI session, on the new run.
    Resume,
    /// Another CLI gets the whole history as a file.
    #[default]
    File,
    /// Another CLI gets an explicit summary.
    Summary,
    /// Another CLI gets no carried context.
    Clean,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct CancelContinue {
    pub(super) old_session: String,
    attempt: Option<String>,
}
pub(super) struct HandoffRun {
    attempt: Option<String>,
    pub(super) phase: &'static str,
    pub(super) cancel: watch::Sender<bool>,
}
pub(super) fn register_continue(app: &App, body: &ContinueChat) -> Result<(), ApiError> {
    if body.provider.known().is_none() {
        return Err(error(StatusCode::BAD_REQUEST, "unknown provider"));
    }
    if let Some(id) = &body.attempt
        && uuid::Uuid::try_parse(id).is_err()
    {
        return Err(error(StatusCode::BAD_REQUEST, "invalid switch attempt"));
    }
    if body.carry == Carry::Resume && body.model.is_none() {
        return Err(error(
            StatusCode::BAD_REQUEST,
            "a native model switch needs a model",
        ));
    }

    validate_launch_options([
        body.model.as_deref(),
        body.account.as_deref(),
        body.effort.as_deref(),
    ])?;
    current_source(app, &body.old_session)?;
    let mut runs = app.handoffs.lock().unwrap();
    if runs.contains_key(&body.old_session) {
        return Err(error(
            StatusCode::CONFLICT,
            "A model switch is already running for this chat",
        ));
    }
    if runs.len() >= 64 {
        return Err(error(
            StatusCode::SERVICE_UNAVAILABLE,
            "Too many model switches",
        ));
    }
    let (cancel, _) = watch::channel(false);
    runs.insert(
        body.old_session.clone(),
        HandoffRun {
            attempt: body.attempt.clone(),
            phase: "preparing",
            cancel,
        },
    );
    Ok(())
}
pub(super) async fn continue_chat(
    State(app): State<App>,
    Body(body): Body<ContinueChat>,
) -> Result<Json<Value>, ApiError> {
    register_continue(&app, &body)?;
    let old = body.old_session.clone();
    let result = enqueue_action(&app, Action::Continue(body)).await;
    // Execute owns cleanup after acceptance, even when the browser disconnects.
    if result
        .as_ref()
        .err()
        .is_some_and(|e| e.status == StatusCode::SERVICE_UNAVAILABLE)
    {
        app.handoffs.lock().unwrap().remove(&old);
    }
    result.map(Json)
}
pub(super) async fn cancel_continue(
    State(app): State<App>,
    Body(body): Body<CancelContinue>,
) -> Result<Json<Value>, ApiError> {
    let runs = app.handoffs.lock().unwrap();
    let run = runs
        .get(&body.old_session)
        .filter(|run| run.attempt == body.attempt)
        .ok_or_else(|| error(StatusCode::NOT_FOUND, "no model switch for this chat"))?;
    if !matches!(run.phase, "preparing" | "summarizing") {
        return Err(error(
            StatusCode::CONFLICT,
            "The new agent is starting; wait for the switch to finish",
        ));
    }
    run.cancel.send_replace(true);
    Ok(Json(json!({"ok":true})))
}
fn continue_phase(app: &App, body: &ContinueChat, phase: &'static str) -> Result<(), ApiError> {
    let old = &body.old_session;
    let mut runs = app.handoffs.lock().unwrap();
    let run = runs
        .get_mut(old)
        .ok_or_else(|| error(StatusCode::CONFLICT, "model switch cancelled"))?;
    if *run.cancel.borrow() {
        return Err(error(StatusCode::CONFLICT, "model switch cancelled"));
    }
    run.phase = phase;
    publish_handoff(app, body, phase, Value::Null, Value::Null);
    Ok(())
}

fn publish_handoff(app: &App, body: &ContinueChat, phase: &str, session: Value, message: Value) {
    let data = json!({
        "old_session": body.old_session,
        "attempt": body.attempt,
        "phase": phase,
        "carry": body.carry,
        "canCancel": matches!(phase, "preparing" | "summarizing"),
        "session": session,
        "error": message,
    });
    app.hub
        .lock()
        .unwrap()
        .publish(Frame::new("handoff", data, None));
}

pub(super) async fn handoff_rows(app: &App, old: &str) -> Result<Vec<Row>, ApiError> {
    let log = resolve_log(&app.root, old, "chair").map_err(|_| unreadable_handoff_log())?;
    read_handoff_log(&log).await
}

fn unreadable_handoff_log() -> ApiError {
    error(
        StatusCode::CONFLICT,
        "The current chat has no readable transcript to carry forward",
    )
}

pub(super) async fn read_handoff_log(log: &Log) -> Result<Vec<Row>, ApiError> {
    let end = row_offsets(&log.path, 1, None)
        .map_err(|e| error(StatusCode::CONFLICT, &e.to_string()))?
        .1;
    let state = read_row_window(log, 0, end, false).await?;
    Ok(state.unfolded_rows())
}

/// The chair's row of `swarm agents --json` for the chat `call` names, or null when it has none.
pub(super) async fn chair_agent(app: &App, call: &CliCall) -> Result<Value, ApiError> {
    read_chair(app, call.args(&["agents", "--json"])).await
}

async fn switch_chair(app: &App, call: &CliCall) -> Result<Value, ApiError> {
    // A normal listing can deliver an inbox message and start a reply while we check.
    read_chair(app, call.args(&["agents", "--json", "--for-switch"])).await
}

async fn read_chair(app: &App, mut read: CliCall) -> Result<Value, ApiError> {
    // An imported chat has no adapter until its first pane. A chat on another adapter keeps it, so
    // the read lists that adapter's panes and not the app's own tmux server.
    read.default_adapter();
    let output = run_cli(app, read, None).await?;
    let agents: Value = serde_json::from_str(&output)
        .map_err(|_| error(StatusCode::BAD_GATEWAY, "invalid agents JSON from swarm"))?;
    Ok(agents["agents"]
        .as_array()
        .and_then(|list| list.iter().find(|a| a["id"] == "orchestrator"))
        .cloned()
        .unwrap_or(Value::Null))
}

/// Same CLI: stop the chair and start its own session again on the new run (ADR 0110).
async fn resume_switch(app: &App, body: &ContinueChat, cli: Provider) -> Result<Value, ApiError> {
    let old = &body.old_session;
    continue_phase(app, body, "preparing")?;
    let call = action_session(app, old)?;
    let chair = switch_chair(app, &call).await?;
    let (provider, chair_id): (Option<String>, Option<String>) = read_connection(&app.root)
        .and_then(|connection| {
            connection.query_row(
                "SELECT chair_provider, chair_id FROM session WHERE id = ?1",
                [old],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })?;

    if provider.as_deref().and_then(Provider::parse) != Some(cli) {
        return Err(error(
            StatusCode::CONFLICT,
            "Native resume needs the chat's own CLI.",
        ));
    }

    // A Codex or AGY chat learns its session id from its first log; before that a resume has
    // nothing to open, and the chair must keep running.
    if chair_id.is_none() {
        return Err(error(
            StatusCode::CONFLICT,
            "This chat has no session to resume before its first reply. Send a message first, then switch.",
        ));
    }

    // launch takes only the CLI's own levels; a refusal after the close would cost a restart.
    if let Some(effort) = body.effort.as_deref()
        && !cli.info().efforts.contains(&effort)
    {
        return Err(error(
            StatusCode::CONFLICT,
            &format!("swarm: --effort {effort} is not a level of this CLI"),
        ));
    }

    let closed = chair["alive"] == true;
    if closed {
        require_idle(app, old, &chair).await?;
        continue_phase(app, body, "starting")?;
        run_cli(app, call.args(&["close", "--now", "orchestrator"]), None).await?;
    } else {
        continue_phase(app, body, "starting")?;
    }

    let account = resume_account(
        Some(cli),
        body.account.as_deref(),
        chair["account"].as_str(),
    );
    let mut call = call;
    // An imported chat has no adapter until its first pane.
    call.adapter = "tmux-swarm".into();
    let launch = |model: Option<&str>, effort: Option<&str>, account: Option<&str>| {
        run_cli(app, resume_launch(&call, model, effort, account), None)
    };

    if let Err(refused) = launch(body.model.as_deref(), body.effort.as_deref(), account).await {
        // A chair closed by this switch starts again on its old run, so the chat keeps a pane.
        // With no old model known, launch uses the role runner or the CLI's own default.
        if closed
            && let Err(again) = launch(
                chair["model"].as_str(),
                chair["effort"].as_str(),
                chair["account"].as_str(),
            )
            .await
        {
            let text = |err: &ApiError| err.text().to_owned();

            return Err(error(
                refused.status,
                &format!(
                    "{} The old run did not start again either: {}",
                    text(&refused),
                    text(&again)
                ),
            ));
        }

        return Err(refused);
    }
    Ok(json!({"ok": true, "session": old, "agent": "orchestrator"}))
}

/// The account a resume launches on. A Codex session lives in its account's home, so a switch that
/// names no account stays there instead of the launch default.
pub(super) fn resume_account<'a>(
    provider: Option<Provider>,
    requested: Option<&'a str>,
    current: Option<&'a str>,
) -> Option<&'a str> {
    if provider == Some(Provider::Codex) {
        requested.or(current)
    } else {
        requested
    }
}

pub(super) async fn execute_continue(app: &App, body: ContinueChat) -> Result<Value, ApiError> {
    execute_continue_timed(
        app,
        body,
        Duration::from_secs(90),
        Duration::from_secs(30),
        Duration::from_secs(1),
    )
    .await
}
pub(super) async fn execute_continue_timed(
    app: &App,
    mut body: ContinueChat,
    summary_wait: Duration,
    ready_wait: Duration,
    poll: Duration,
) -> Result<Value, ApiError> {
    let mut result = async {
        let old = &body.old_session;
        let provider = body.provider.known().ok_or_else(|| error(StatusCode::BAD_REQUEST, "unknown provider"))?;
        let mut cancelled = app.handoffs.lock().unwrap().get(old).ok_or_else(|| error(StatusCode::CONFLICT, "model switch cancelled"))?.cancel.subscribe();
        if *cancelled.borrow() { return Err(error(StatusCode::CONFLICT, "model switch cancelled")); }
        let mut call = current_source(app, old)?;

        call.default_adapter();
        if body.carry == Carry::Resume {
            let resumed = resume_switch(app, &body, provider).await?;
            remember_started_model(app, old).await;
            return Ok(resumed);
        }

        let original = if body.recovery.is_some() {
            Some(carry::current_log_stamp(app, old).await?)
        } else {
            None
        };
        let first = tokio::select! {
            biased;
            _ = cancelled.changed() => return Err(error(StatusCode::CONFLICT, "model switch cancelled")),
            prepared = prepare_carry(app, &mut body, &call, summary_wait, poll) => prepared?,
        };

        let old = &body.old_session;
        continue_phase(app, &body, "starting")?;
        let (started, mut pending) = new_chat_now(app, NewChat { cwd: call.cwd.to_string_lossy().into_owned(), role: body.recovery.as_ref().map(|f| f.profile.clone()), provider: Some(provider.to_string()), model: body.model.clone(), account: body.account.clone(), effort: body.effort.clone(), prompt: None, place: Some(Place::Here) }).await?;
        let session = started["session"].as_str().unwrap();
        let next = CliCall { args: vec![], cwd: call.cwd.clone(), session: Some(session.into()), adapter: "tmux-swarm".into() };

        let done = async {
            if let Some(first) = first {
                continue_phase(app, &body, "waiting")?;
                wait_for_carry(app, &next, session, provider, ready_wait, poll).await?;
                let mut delivery = next.args(&["type", "orchestrator"]);

                if let Some(failure) = &body.recovery {
                    let pane = swarm::store::require_pane(&read_connection(&app.root)?,session,"orchestrator")?;
                    fallback::wait_ready(app, &next, "orchestrator", &pane).await?;
                    failure.check_chair(app, &chair_agent(app, &call).await?)?;
                    if original != Some(carry::current_log_stamp(app, old).await?) {
                        return Err(error(StatusCode::CONFLICT,"The transcript changed during recovery. Check it before resuming."));
                    }
                    pending.source = Some(app.root.join(format!("runs/{old}/orchestrator.profile.json")));
                    delivery.args.extend(["--handoff-pane".into(), pane, "--handoff-source".into(), old.clone()]);
                }

                continue_phase(app, &body, "delivering")?;
                run_cli(app, delivery, Some(first)).await?;
                pending.keep();
            }
            run_cli(app, call.args(&["session", "continue", session, old]), None).await?;
            pending.keep();
            remember_started_model(app, session).await;
            Ok(())
        }.await;

        if done.is_err() {
            pending.discard().await;
        }
        done.map(|()| started)
    }.await;

    match &mut result {
        Ok(value) => publish_handoff(
            app,
            &body,
            "completed",
            value["session"].clone(),
            Value::Null,
        ),

        Err(e) => {
            // The HTTP failure may arrive before the browser receives the progress stream.
            if body.carry == Carry::File {
                e.body.0["carry"] = json!(body.carry);
            }

            let phase = if e.text() == "model switch cancelled" {
                "cancelled"
            } else {
                "failed"
            };
            publish_handoff(app, &body, phase, Value::Null, e.body.0["error"].clone());
        }
    }

    app.handoffs.lock().unwrap().remove(&body.old_session);
    result
}

fn chair_stopped(chair: &Value) -> bool {
    let state = AgentState::from_wire(&chair["state"]);
    chair["prompt"].is_null()
        && !matches!(state, Some(AgentState::Waiting { .. }))
        && (matches!(state, Some(AgentState::Failed(_))) || swarm::bus::has_live_usage_limit(chair))
}

async fn require_idle(app: &App, old: &str, chair: &Value) -> Result<(), ApiError> {
    let stopped = chair_stopped(chair);
    let working = AgentState::from_wire(&chair["state"]) == Some(AgentState::Working);
    let active = if working && !stopped {
        true
    } else if let Some(log) = resolve_log_if_present(&app.root, old, "chair")? {
        // A failed turn can leave an unanswered user row that is_active treats as a live reply.
        !stopped && view::is_active(&read_handoff_log(&log).await?)
    } else {
        false
    };

    if active {
        return Err(error(
            StatusCode::CONFLICT,
            "Wait for the current reply to finish, or stop it before switching model.",
        ));
    }
    Ok(())
}

async fn wait_for_carry(
    app: &App,
    next: &CliCall,
    session: &str,
    provider: Provider,
    wait: Duration,
    poll: Duration,
) -> Result<(), ApiError> {
    tokio::time::timeout(wait, async {
        loop {
            tokio::time::sleep(poll).await;
            let agy = provider == Provider::Agy;
            let cmd = if agy { "agents" } else { "sessions" };

            let output = run_cli(app, next.args(&[cmd, "--json"]), None).await?;
            let listing: Value = serde_json::from_str(&output).map_err(|_| {
                error(
                    StatusCode::BAD_GATEWAY,
                    "invalid readiness listing from swarm",
                )
            })?;
            let ready = if agy {
                handoff::agy_ready(&listing)
            } else {
                listing[cmd].as_array().is_some_and(|rows| {
                    rows.iter()
                        .any(|s| s["id"] == session && handoff::ready(s, provider))
                })
            };
            if ready {
                return Ok(());
            }
        }
    })
    .await
    .map_err(|_| {
        error(
            StatusCode::GATEWAY_TIMEOUT,
            "The new agent did not become ready for the handoff",
        )
    })?
}

/// Saves the chat `text` of session `old` as `<swarm home>/handoffs/<old>.md`, mode 0600.
// ponytail: handoff files are never removed; prune by age if the folder grows.
pub(super) async fn chat_file(
    app: &App,
    old: &str,
    text: String,
) -> Result<std::path::PathBuf, ApiError> {
    let dir = app.root.join("handoffs");
    let path = dir.join(format!("{old}.md"));
    let saved = path.clone();
    blocking(move || {
        use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        std::io::Write::write_all(
            &mut std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(true)
                .mode(0o600)
                .open(&saved)?,
            text.as_bytes(),
        )
    })
    .await?
    .map_err(|e| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Could not save the chat for the new agent: {e}"),
        )
    })?;
    Ok(path)
}

#[cfg(test)]
#[tokio::test]
async fn only_current_limits_pass_the_switch_working_check() {
    let fixture = super::test_support::Fixture::new();
    std::fs::write(
        &fixture.log,
        concat!(
            "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"Check this\"}}\n",
            "{\"type\":\"system\",\"subtype\":\"turn_duration\",\"durationMs\":1000}\n",
        ),
    )
    .unwrap();

    for source in ["screen", "hook"] {
        let chair = json!({"alive":true,"state":"working","state_source":source,"usage_limit":{}});
        require_idle(&fixture.app, &fixture.session, &chair)
            .await
            .unwrap();
    }

    for chair in [
        json!({"alive":true,"state":"working","state_source":"screen"}),
        json!({"alive":true,"state":"working","usage_limit":{},"prompt":{"question":"Continue?"}}),
    ] {
        let err = require_idle(&fixture.app, &fixture.session, &chair)
            .await
            .unwrap_err();
        assert_eq!(err.status, StatusCode::CONFLICT);
    }

    // A non-working chair goes to the log check, even when it has a prompt.
    std::fs::remove_file(&fixture.log).unwrap();
    let blocked = json!({"alive":true,"state":"blocked","prompt":{"question":"Continue?"}});
    let err = require_idle(&fixture.app, &fixture.session, &blocked)
        .await
        .unwrap_err();
    assert_eq!(err.status, StatusCode::NOT_FOUND);
    assert_eq!(err.body.0["error"], "transcript log unavailable");
}

#[cfg(test)]
#[path = "continue_chat/tests.rs"]
mod tests;
