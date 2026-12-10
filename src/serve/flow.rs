//! Swarm-native Flow API: read bridge state/SQLite items, pause/resume, and guided setup.

mod setup;
#[cfg(test)]
mod tests;

use super::*;
use rusqlite::{Connection, OpenFlags};

pub(super) const BRIDGE_DIR_REL: &str = "flow/composio-bridge";

pub(super) fn bridge_dir(app: &App) -> PathBuf {
    app.root.join(BRIDGE_DIR_REL)
}

fn pause_path(dir: &Path, cfg: Option<&setup::FlowConfig>) -> PathBuf {
    cfg.and_then(|c| (!c.pause_file.is_empty()).then(|| PathBuf::from(&c.pause_file)))
        .unwrap_or_else(|| dir.join("paused"))
}

fn read_snapshot(app: &App) -> Result<Value, String> {
    let dir = bridge_dir(app);
    let now = swarm::now();
    let cfg = setup::load_config(&dir)?;
    let paused = pause_path(&dir, cfg.as_ref()).exists();

    let db = read_sqlite(&dir.join("state.sqlite"))?;
    let listen_port = cfg.as_ref().map_or(setup::DEFAULT_PORT, |c| c.listen_port);
    let listen_host = cfg
        .as_ref()
        .map_or(setup::DEFAULT_HOST, |c| c.listen_host.as_str());
    let listen_url = format!("http://{listen_host}:{listen_port}");

    let (bridge_running, listener_running) = if cfg.is_some() && setup::probe_enabled() {
        std::thread::scope(|s| {
            let b = s.spawn(|| setup::probe_bridge_health(listen_host, listen_port));
            let l = s.spawn(|| setup::probe_launchd_running(setup::LISTENER_LABEL));
            (b.join().unwrap_or(false), l.join().unwrap_or(false))
        })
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

    Ok(json!({
        "version": 2,
        "now_unix_secs": now,
        "configured": cfg.is_some(),
        "paused": paused,
        "lead_session_id": db.lead_session_id,
        "config": config_summary,
        "bridge": {
            "running": bridge_running,
            "listener_running": listener_running,
            "listen_url": listen_url,
        },
        "items": db.items,
        "events": db.events,
    }))
}

#[derive(Default)]
struct FlowDbState {
    items: Vec<Value>,
    events: Vec<Value>,
    lead_session_id: Option<String>,
}

fn read_sqlite(db_path: &Path) -> Result<FlowDbState, String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = match Connection::open_with_flags(db_path, flags) {
        Ok(conn) => conn,
        Err(_) if !db_path.exists() => return Ok(FlowDbState::default()),
        Err(err) => return Err(format!("Could not open Flow database: {err}")),
    };

    let _ = conn.busy_timeout(Duration::from_millis(500));
    let items = read_threads(&conn).map_err(|e| format!("Could not read Flow threads: {e}"))?;
    let events = read_events(&conn).map_err(|e| format!("Could not read Flow events: {e}"))?;
    let lead_session_id = read_meta(&conn, "lead_session_id");
    Ok(FlowDbState {
        items,
        events,
        lead_session_id,
    })
}

fn read_meta(conn: &Connection, key: &str) -> Option<String> {
    conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
        row.get::<_, String>(0)
    })
    .ok()
    .filter(|val| !val.trim().is_empty())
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

    rows.collect()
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

    rows.collect()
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

pub(super) async fn pause(
    State(app): State<App>,
    body: Result<Json<Empty>, JsonRejection>,
) -> Result<Json<Value>, ApiError> {
    let _ = body.map_err(|e| error(e.status(), &e.body_text()))?;

    tokio::task::spawn_blocking(move || {
        let dir = bridge_dir(&app);
        std::fs::create_dir_all(&dir)
            .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?;

        let cfg = setup::load_config(&dir)
            .map_err(|msg| error(StatusCode::INTERNAL_SERVER_ERROR, &msg))?;
        let target = pause_path(&dir, cfg.as_ref());
        std::fs::write(&target, format!("paused_at={}\n", swarm::now()))
            .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?;

        read_snapshot(&app)
            .map(Json)
            .map_err(|msg| error(StatusCode::INTERNAL_SERVER_ERROR, &msg))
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
        let cfg = setup::load_config(&dir)
            .map_err(|msg| error(StatusCode::INTERNAL_SERVER_ERROR, &msg))?;
        let target = pause_path(&dir, cfg.as_ref());

        if let Err(err) = std::fs::remove_file(&target)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()));
        }

        read_snapshot(&app)
            .map(Json)
            .map_err(|msg| error(StatusCode::INTERNAL_SERVER_ERROR, &msg))
    })
    .await
    .map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "Could not resume Flow"))?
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
