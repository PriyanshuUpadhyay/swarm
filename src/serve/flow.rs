//! Swarm-native Flow API: read bridge state/SQLite items, pause/resume, and guided setup.

mod setup;
#[cfg(test)]
mod tests;

use super::*;
use rusqlite::{Connection, OpenFlags};
use std::time::{SystemTime, UNIX_EPOCH};

pub(super) const BRIDGE_DIR_REL: &str = "flow/composio-bridge";

pub(super) fn bridge_dir(app: &App) -> PathBuf {
    app.root.join(BRIDGE_DIR_REL)
}

fn now_unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn read_snapshot(app: &App) -> Value {
    let dir = bridge_dir(app);
    let now = now_unix_secs();
    let cfg = setup::load_config(&dir);
    let pause_path = cfg
        .as_ref()
        .and_then(|c| (!c.pause_file.is_empty()).then(|| PathBuf::from(&c.pause_file)))
        .unwrap_or_else(|| dir.join("paused"));
    let paused = pause_path.exists();

    let (items, events) = read_sqlite(&dir.join("state.sqlite"));
    let listen_port = cfg.as_ref().map_or(setup::DEFAULT_PORT, |c| c.listen_port);
    let listen_host = cfg
        .as_ref()
        .map_or(setup::DEFAULT_HOST, |c| c.listen_host.as_str());
    let listen_url = format!("http://{listen_host}:{listen_port}");

    let (bridge_running, listener_running) = if cfg.is_some() && setup::probe_enabled() {
        (
            setup::probe_bridge_health(listen_host, listen_port),
            setup::probe_launchd_running(setup::LISTENER_LABEL),
        )
    } else {
        (false, false)
    };

    let config_summary = cfg.as_ref().map(|c| {
        json!({
            "project_cwd": c.swarm.project_cwd,
            "repo": c.github.repo,
            "base_branch": c.github.base_branch,
            "composio_project": setup::effective_composio_project(&dir, c),
            "slack_enabled": c.slack.enabled,
            "github_enabled": c.github.enabled,
            "linear_enabled": c.linear.enabled,
            "roles": {
                "slack_mention": c.swarm.roles.slack_mention,
                "linear": c.swarm.roles.linear,
                "github_pr": c.swarm.roles.github_pr,
            }
        })
    });

    json!({
        "version": 2,
        "now_unix_secs": now,
        "configured": cfg.is_some(),
        "paused": paused,
        "config": config_summary,
        "bridge": {
            "running": bridge_running,
            "listener_running": listener_running,
            "listen_url": listen_url,
        },
        "items": items,
        "events": events,
    })
}

fn read_sqlite(db_path: &Path) -> (Vec<Value>, Vec<Value>) {
    if !db_path.exists() {
        return (Vec::new(), Vec::new());
    }
    let Ok(conn) = Connection::open_with_flags(
        db_path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) else {
        return (Vec::new(), Vec::new());
    };
    let _ = conn.busy_timeout(Duration::from_millis(500));

    let items = read_threads(&conn).unwrap_or_default();
    let events = read_events(&conn).unwrap_or_default();
    (items, events)
}

fn read_threads(conn: &Connection) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = conn.prepare(
        "SELECT item_key, source, status, chat_title, swarm_session_id, swarm_workspace, \
         swarm_role, source_url, draft_pr_url, created_unix_secs, replied_unix_secs \
         FROM threads WHERE status != 'seeded' \
         ORDER BY created_unix_secs DESC LIMIT 50",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(json!({
            "item_key": row.get::<_, String>(0)?,
            "source": row.get::<_, String>(1)?,
            "status": row.get::<_, String>(2)?,
            "title": row.get::<_, Option<String>>(3)?,
            "swarm_session_id": row.get::<_, Option<String>>(4)?,
            "swarm_workspace": row.get::<_, Option<String>>(5)?,
            "swarm_role": row.get::<_, Option<String>>(6)?,
            "source_url": row.get::<_, Option<String>>(7)?,
            "draft_pr_url": row.get::<_, Option<String>>(8)?,
            "created_unix_secs": row.get::<_, i64>(9)?,
            "replied_unix_secs": row.get::<_, Option<i64>>(10)?,
        }))
    })?;
    Ok(rows.filter_map(Result::ok).collect())
}

fn read_events(conn: &Connection) -> rusqlite::Result<Vec<Value>> {
    let mut stmt = conn.prepare(
        "SELECT event_key, item_key, source, received_unix_secs, disposition \
         FROM events ORDER BY received_unix_secs DESC LIMIT 20",
    )?;
    let rows = stmt.query_map([], |row| {
        Ok(json!({
            "event_key": row.get::<_, String>(0)?,
            "item_key": row.get::<_, Option<String>>(1)?,
            "source": row.get::<_, String>(2)?,
            "received_unix_secs": row.get::<_, i64>(3)?,
            "disposition": row.get::<_, String>(4)?,
        }))
    })?;
    Ok(rows.filter_map(Result::ok).collect())
}

pub(super) async fn read(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || Json(read_snapshot(&app)))
        .await
        .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Could not read Flow"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Empty {}

pub(super) async fn pause(
    State(app): State<App>,
    body: Result<Json<Empty>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let _ = body.map_err(|e| error(e.status(), &e.body_text()))?;
    tokio::task::spawn_blocking(move || {
        let dir = bridge_dir(&app);
        std::fs::create_dir_all(&dir)
            .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?;
        let pause_path = setup::load_config(&dir)
            .and_then(|c| (!c.pause_file.is_empty()).then(|| PathBuf::from(c.pause_file)))
            .unwrap_or_else(|| dir.join("paused"));
        std::fs::write(&pause_path, format!("paused_at={}\n", now_unix_secs()))
            .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?;
        Ok(Json(read_snapshot(&app)))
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
        let pause_path = setup::load_config(&dir)
            .and_then(|c| (!c.pause_file.is_empty()).then(|| PathBuf::from(c.pause_file)))
            .unwrap_or_else(|| dir.join("paused"));
        if let Err(err) = std::fs::remove_file(&pause_path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()));
        }
        Ok(Json(read_snapshot(&app)))
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Could not resume Flow"))?
}

pub(super) async fn setup_read(State(app): State<App>) -> Result<Json<Value>, ApiError> {
    tokio::task::spawn_blocking(move || {
        let env = setup::FlowEnv::for_app(&app);
        let report = setup::read_setup(&env);
        Json(report)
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
        let mut snap = read_snapshot(&app);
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
