//! Swarm-native Flow API: read bridge state/SQLite items, pause/resume, queue dismiss, and guided setup.

#[cfg(test)]
mod contract_tests;
mod db;
mod db_actions;
#[cfg(test)]
mod db_tests;
mod legacy;
mod resend_policy;
#[cfg(test)]
mod resend_tests;
mod setup;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod upgrade_tests;

use super::background::live_agents;
use super::*;
use db::{FlowDbState, read_sqlite};
use db_actions::{
    QueueActionError, ResendOutcome, ResendTarget, dismiss_queued_event, resend_flow_event,
};
use swarm::agent_state::AgentState;

pub(super) const BRIDGE_DIR_REL: &str = "flow/composio-bridge";
const PUMP_TOKEN_FILE: &str = "pump-token";
const MAX_EVENT_KEY_BYTES: usize = 512;

fn child_worker_holds_delivery(agent: &Value) -> bool {
    let id = agent["id"].as_str().unwrap_or("");
    let role = agent["role"].as_str().unwrap_or("");
    if id == "orchestrator" || role == "chair" {
        return false;
    }

    let state = agent["state"].as_str().unwrap_or("").to_ascii_lowercase();
    state.is_empty()
        || state == AgentState::Working.as_sql()
        || state == AgentState::waiting(None).as_sql()
}

fn attach_holding_workers(app: &App, items: &mut [Value]) {
    let hub = app.hub.lock().unwrap();

    for item in items {
        if item["delivery_pending"].as_bool() != Some(true) {
            continue;
        }

        let Some(sid) = item["swarm_session_id"].as_str() else {
            continue;
        };

        let Some(arr) = hub.agents.get(sid) else {
            continue;
        };

        let ids: Vec<&str> = live_agents(arr)
            .filter(|agent| child_worker_holds_delivery(agent))
            .filter_map(|agent| agent["id"].as_str())
            .collect();

        item["holding_worker_ids"] = json!(ids);
    }
}

pub(super) fn bridge_dir(app: &App) -> PathBuf {
    app.root.join(BRIDGE_DIR_REL)
}

fn pause_path(dir: &Path, cfg: Option<&setup::FlowConfig>) -> PathBuf {
    cfg.and_then(|c| (!c.pause_file.is_empty()).then(|| PathBuf::from(&c.pause_file)))
        .unwrap_or_else(|| setup::default_pause_file(dir))
}

fn config_summary(cfg: Option<&setup::FlowConfig>) -> Option<Value> {
    cfg.map(|c| {
        json!({
            "repo": c.github.repo,
            "base_branch": c.github.base_branch,
            "max_concurrent_chats": c.swarm.max_concurrent_chats,
            "pr_debounce_secs": c.github.debounce_secs,
        })
    })
}

fn snapshot_json(
    now: u64,
    configured: bool,
    paused: bool,
    listen_url: &str,
    bridge_running: bool,
    cfg: Option<&setup::FlowConfig>,
    db: FlowDbState,
) -> Value {
    let bridge = json!({ "running": bridge_running, "listen_url": listen_url });

    json!({
        "version": 3,
        "now_unix_secs": now,
        "configured": configured,
        "paused": paused,
        "waiting_total": db.waiting_total,
        "items_total": db.items_total,
        "pending_total": db.pending_total,
        "events_total": db.events_total,
        "events_capped": db.events_capped,

        "sent_total": db.sent_events.len() + usize::from(db.sent_capped),
        "sent_capped": db.sent_capped,
        "sent_events": db.sent_events,

        "config": config_summary(cfg),
        "bridge": bridge,
        "items": db.items,
        "pending_events": db.pending_events,
        "events": db.events,
    })
}

fn read_snapshot_inner(app: &App, tolerant_config: bool) -> Result<Value, String> {
    let dir = bridge_dir(app);
    let now = swarm::now();
    let cfg = if tolerant_config {
        setup::load_config(&dir).ok().flatten()
    } else {
        setup::load_config(&dir)?
    };
    let paused = pause_path(&dir, cfg.as_ref()).exists();
    let active_workspace = cfg
        .as_ref()
        .map(|c| (c.swarm.project_cwd.as_str(), c.github.repo.as_str()));

    let mut db = read_sqlite(&dir.join("state.sqlite"), active_workspace)?;
    attach_holding_workers(app, &mut db.items);
    let listen_port = cfg.as_ref().map_or(setup::DEFAULT_PORT, |c| c.listen_port);
    let listen_host = cfg
        .as_ref()
        .map_or(setup::DEFAULT_HOST, |c| c.listen_host.as_str());
    let listen_url = format!("http://{listen_host}:{listen_port}");

    let bridge_running = cfg.is_some()
        && setup::probe_enabled()
        && setup::probe_bridge_health(listen_host, listen_port);

    Ok(snapshot_json(
        now,
        cfg.is_some(),
        paused,
        &listen_url,
        bridge_running,
        cfg.as_ref(),
        db,
    ))
}

fn read_snapshot(app: &App) -> Result<Value, String> {
    read_snapshot_inner(app, false)
}

fn fallback_pause_snapshot(dir: &Path, paused: bool) -> Value {
    let now = swarm::now();
    let db = read_sqlite(&dir.join("state.sqlite"), None).unwrap_or_default();
    let listen_url = format!("http://{}:{}", setup::DEFAULT_HOST, setup::DEFAULT_PORT);
    snapshot_json(now, false, paused, &listen_url, false, None, db)
}

fn snapshot_after_pause(app: &App, dir: &Path, paused: bool) -> Json<Value> {
    Json(read_snapshot(app).unwrap_or_else(|_| fallback_pause_snapshot(dir, paused)))
}

fn read_pump_token(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(PUMP_TOKEN_FILE))
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
}

fn nudge_pump_if_enabled(dir: &Path, cfg: Option<&setup::FlowConfig>) {
    if setup::probe_enabled()
        && let Some(cfg) = cfg
        && let Some(pump_token) = read_pump_token(dir)
    {
        setup::nudge_bridge_pump(&cfg.listen_host, cfg.listen_port, &pump_token);
    }
}

pub(super) async fn read(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        read_snapshot(&app)
            .map(Json)
            .map_err(|msg| error(StatusCode::INTERNAL_SERVER_ERROR, &msg))
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Could not read Flow"))?
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Empty {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DismissBody {
    event_key: String,
    #[serde(default)]
    confirm_uncertain: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ResendBody {
    event_key: Option<String>,
    item_key: Option<String>,
}

fn validate_key(raw: &str, field: &str) -> Result<String, ApiError> {
    let key = raw.trim();
    if key.is_empty()
        || key.len() > MAX_EVENT_KEY_BYTES
        || key.bytes().any(|b| b.is_ascii_control())
    {
        return Err(error(
            StatusCode::BAD_REQUEST,
            &format!("Invalid Flow {field}."),
        ));
    }
    Ok(key.to_owned())
}

fn map_queue_action_error(err: QueueActionError) -> ApiError {
    match err {
        QueueActionError::NotFound => {
            error(StatusCode::NOT_FOUND, "Flow event not found in queue.")
        }
        QueueActionError::Conflict(msg) => error(StatusCode::CONFLICT, &msg),
        QueueActionError::Db(msg) => error(StatusCode::INTERNAL_SERVER_ERROR, &msg),
    }
}

pub(super) async fn dismiss_event(
    State(app): State<App>,
    body: Result<Json<DismissBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(req) = body.map_err(|_| {
        error(
            StatusCode::BAD_REQUEST,
            "Expected JSON with event_key and an optional confirm_uncertain boolean.",
        )
    })?;
    let event_key = validate_key(&req.event_key, "event_key")?;

    tokio::task::spawn_blocking(move || {
        let dir = bridge_dir(&app);
        dismiss_queued_event(&dir.join("state.sqlite"), &event_key, req.confirm_uncertain)
            .map_err(map_queue_action_error)?;

        read_snapshot_inner(&app, true)
            .map(Json)
            .map_err(|msg| error(StatusCode::INTERNAL_SERVER_ERROR, &msg))
    })
    .await
    .map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not dismiss Flow event",
        )
    })?
}

fn map_bridge_resend_error(err: setup::BridgeResendError) -> ApiError {
    match err {
        setup::BridgeResendError::BadRequest(msg) => error(StatusCode::BAD_REQUEST, &msg),
        setup::BridgeResendError::NotFound(msg) => error(StatusCode::NOT_FOUND, &msg),
        setup::BridgeResendError::Conflict(msg) => error(StatusCode::CONFLICT, &msg),
        setup::BridgeResendError::Unavailable(msg) => error(StatusCode::SERVICE_UNAVAILABLE, &msg),
        setup::BridgeResendError::Failed(msg) => error(StatusCode::BAD_GATEWAY, &msg),
    }
}

fn map_resend_action_error(err: QueueActionError) -> ApiError {
    match err {
        QueueActionError::NotFound => error(StatusCode::NOT_FOUND, "Flow event or chat not found."),
        other => map_queue_action_error(other),
    }
}

pub(super) async fn resend_event(
    State(app): State<App>,
    body: Result<Json<ResendBody>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let Json(req) = body.map_err(|_| {
        error(
            StatusCode::BAD_REQUEST,
            "Expected JSON with either event_key or item_key.",
        )
    })?;

    let target = match (req.event_key, req.item_key) {
        (Some(raw), None) => ResendTarget::EventKey(validate_key(&raw, "event_key")?),
        (None, Some(raw)) => ResendTarget::ItemKey(validate_key(&raw, "item_key")?),
        _ => {
            return Err(error(
                StatusCode::BAD_REQUEST,
                "Expected JSON with exactly one of event_key or item_key.",
            ));
        }
    };

    tokio::task::spawn_blocking(move || {
        let dir = bridge_dir(&app);
        let cfg = setup::load_config(&dir)
            .map_err(|msg| error(StatusCode::INTERNAL_SERVER_ERROR, &msg))?;
        let active_workspace = cfg
            .as_ref()
            .map(|c| (c.swarm.project_cwd.as_str(), c.github.repo.as_str()));

        let outcome = resend_flow_event(
            &dir.join("state.sqlite"),
            &target,
            active_workspace,
            swarm::now() as i64,
        )
        .map_err(map_resend_action_error)?;

        match outcome {
            ResendOutcome::Enqueued | ResendOutcome::AlreadyQueued => {
                if !pause_path(&dir, cfg.as_ref()).exists() {
                    nudge_pump_if_enabled(&dir, cfg.as_ref());
                }
            }

            ResendOutcome::NeedsGithubPrFallback {
                pr_number,
                item_key,
                event_key,
            } => {
                let Some(cfg) = cfg.as_ref() else {
                    return Err(error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Flow bridge is not configured.",
                    ));
                };

                let Some(pump_token) = read_pump_token(&dir) else {
                    return Err(error(
                        StatusCode::SERVICE_UNAVAILABLE,
                        "Local Flow bridge is not running. Start it in Setup to resend GitHub PR events.",
                    ));
                };

                setup::request_bridge_resend_pr(
                    &cfg.listen_host,
                    cfg.listen_port,
                    &pump_token,
                    pr_number,
                    &item_key,
                    event_key.as_deref(),
                )
                .map_err(map_bridge_resend_error)?;
            }
        }

        read_snapshot_inner(&app, true)
            .map(Json)
            .map_err(|msg| error(StatusCode::INTERNAL_SERVER_ERROR, &msg))
    })
    .await
    .map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not resend Flow event",
        )
    })?
}

pub(super) async fn pause(
    State(app): State<App>,
    body: Result<Json<Empty>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let _ = body.map_err(|e| error(e.status(), &e.body_text()))?;

    tokio::task::spawn_blocking(move || {
        let dir = bridge_dir(&app);
        std::fs::create_dir_all(&dir)
            .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?;

        // Keep the Pause kill switch working even if config.json was hand-edited and is invalid.
        let cfg = setup::load_config(&dir).ok().flatten();
        let target = pause_path(&dir, cfg.as_ref());
        std::fs::write(&target, format!("paused_at={}\n", swarm::now()))
            .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?;

        Ok(snapshot_after_pause(&app, &dir, true))
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Could not pause Flow"))?
}

pub(super) async fn resume(
    State(app): State<App>,
    body: Result<Json<Empty>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let _ = body.map_err(|e| error(e.status(), &e.body_text()))?;

    tokio::task::spawn_blocking(move || {
        let dir = bridge_dir(&app);
        let cfg = setup::load_config(&dir).ok().flatten();
        let target = pause_path(&dir, cfg.as_ref());

        if let Err(err) = std::fs::remove_file(&target)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()));
        }

        nudge_pump_if_enabled(&dir, cfg.as_ref());

        Ok(snapshot_after_pause(&app, &dir, false))
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Could not resume Flow"))?
}

pub(super) fn sync_installed_bridge_on_startup(app: &App) {
    let env = setup::FlowEnv::for_app(app);
    match setup::sync_installed_bridge(&env) {
        Ok(true) => {
            eprintln!("swarm ui: synced flow-composio-bridge and triggered LaunchAgent reload");
        }
        Ok(false) => {}
        Err(msg) => {
            eprintln!("swarm ui: could not auto-update flow-composio-bridge: {msg}");
        }
    }
}

pub(super) async fn setup_read(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let env = setup::FlowEnv::for_app(&app);
        Json(setup::read_setup(&env))
    })
    .await
    .map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not read Flow setup",
        )
    })
}

pub(super) async fn setup_write(
    State(app): State<App>,
    body: Result<Json<setup::SetupRequest>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let request = body
        .map_err(|rejection| {
            error(
                rejection.status(),
                "The setup request has a missing, unknown or wrong-typed field.",
            )
        })?
        .0;

    tokio::task::spawn_blocking(move || {
        let env = setup::FlowEnv::for_app(&app);
        let result = setup::apply_step(&env, request).map_err(|err| match err {
            setup::StepError::BadRequest(msg) => error(StatusCode::BAD_REQUEST, &msg),
            setup::StepError::Failed(msg) => error(StatusCode::INTERNAL_SERVER_ERROR, &msg),
        })?;

        let mut snap =
            read_snapshot(&app).map_err(|msg| error(StatusCode::INTERNAL_SERVER_ERROR, &msg))?;
        snap["report"] = result;
        Ok(Json(snap))
    })
    .await
    .map_err(|_| {
        error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Could not save Flow setup",
        )
    })?
}
