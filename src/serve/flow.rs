//! Swarm-native Flow API: read bridge state/SQLite items, pause/resume, and guided setup.

#[cfg(test)]
mod contract_tests;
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
        .unwrap_or_else(|| setup::default_pause_file(dir))
}

fn config_summary(cfg: Option<&setup::FlowConfig>) -> Option<Value> {
    cfg.map(|c| {
        json!({
            "repo": c.github.repo,
            "base_branch": c.github.base_branch,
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
        "version": 2,
        "now_unix_secs": now,
        "configured": configured,
        "paused": paused,
        "lead_session_id": db.lead_session_id,
        "waiting_total": db.waiting_total,
        "pending_total": db.pending_total,
        "sent_total": db.sent_total,
        "config": config_summary(cfg),
        "bridge": bridge,
        "items": db.items,
        "pending_events": db.pending_events,
        "sent_events": db.sent_events,
        "events": db.events,
    })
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

fn fallback_pause_snapshot(dir: &Path, paused: bool) -> Value {
    let db = read_sqlite(&dir.join("state.sqlite")).unwrap_or_default();
    let listen_url = format!("http://{}:{}", setup::DEFAULT_HOST, setup::DEFAULT_PORT);
    snapshot_json(swarm::now(), false, paused, &listen_url, false, None, db)
}

#[derive(Default)]
struct FlowDbState {
    items: Vec<Value>,
    pending_events: Vec<Value>,
    pending_total: i64,
    sent_events: Vec<Value>,
    sent_total: i64,
    events: Vec<Value>,
    lead_session_id: Option<String>,
    waiting_total: i64,
}

fn read_sqlite(db_path: &Path) -> Result<FlowDbState, String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let conn = match Connection::open_with_flags(db_path, flags) {
        Ok(conn) => conn,
        Err(_) if !db_path.exists() => return Ok(FlowDbState::default()),
        Err(err) => return Err(format!("Could not open Flow database: {err}")),
    };

    let _ = conn.busy_timeout(Duration::from_millis(500));
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Could not start Flow read transaction: {e}"))?;

    let has_queue = tx
        .table_exists(None, "lead_queue")
        .map_err(|e| format!("Could not inspect Flow schema: {e}"))?;
    let items = read_threads(&tx).map_err(|e| format!("Could not read Flow threads: {e}"))?;
    let (pending_events, pending_total) = if has_queue {
        read_pending_events(&tx).map_err(|e| format!("Could not read Flow lead queue: {e}"))?
    } else {
        (Vec::new(), 0)
    };
    let (sent_events, sent_total) = if has_queue {
        read_sent_events(&tx).map_err(|e| format!("Could not read Flow sent events: {e}"))?
    } else {
        (Vec::new(), 0)
    };

    let events =
        read_events(&tx, has_queue).map_err(|e| format!("Could not read Flow events: {e}"))?;
    let lead_session_id = read_meta(&tx, "lead_session_id");
    let waiting_total = tx
        .query_row(
            "SELECT COUNT(*) FROM threads WHERE status = 'waiting'",
            [],
            |row| row.get::<_, i64>(0),
        )
        .unwrap_or(0);

    Ok(FlowDbState {
        items,
        pending_events,
        pending_total,
        sent_events,
        sent_total,
        events,
        lead_session_id,
        waiting_total,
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
    let mut stmt = conn.prepare(&format!(
        "SELECT item_key, source, status, chat_title, swarm_session_id, swarm_workspace, \
         swarm_role, source_url, draft_pr_url, created_unix_secs, replied_unix_secs \
         FROM threads WHERE status != 'seeded' \
         ORDER BY (status = 'waiting') DESC, created_unix_secs DESC LIMIT {PAGE_LIMIT}"
    ))?;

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

const LIVE_QUEUE_STATUSES: &str = "'pending', 'starting'";
const PAGE_LIMIT: usize = 50;
const EVENTS_LIMIT: usize = 100;
const LEAD_SKIP_PREFIX: &str = "lead_skip:";
const LEAD_NOTIFY_PREFIX: &str = "lead_notify_dm:";
const LEAD_FOLLOWUP_PREFIX: &str = "lead_followup:";

fn strip_numeric_suffix(s: &str, sep: char) -> Option<&str> {
    let (head, tail) = s.rsplit_once(sep)?;
    (!head.is_empty() && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()))
        .then_some(head)
}

fn parse_decision_item_key(event_key: &str) -> Option<&str> {
    if let Some(rest) = event_key.strip_prefix(LEAD_SKIP_PREFIX) {
        let key = strip_numeric_suffix(rest, '@').unwrap_or(rest);
        return (!key.is_empty()).then_some(key);
    }

    if let Some(rest) = event_key.strip_prefix(LEAD_NOTIFY_PREFIX) {
        return strip_numeric_suffix(rest, ':');
    }

    if let Some(rest) = event_key.strip_prefix(LEAD_FOLLOWUP_PREFIX) {
        let without_ns = strip_numeric_suffix(rest, ':').unwrap_or(rest);
        let (key, _sess) = without_ns.rsplit_once(':')?;
        return (!key.is_empty()).then_some(key);
    }

    None
}

fn queue_row_json(
    row: &rusqlite::Row<'_>,
    delivered: Option<Option<i64>>,
) -> rusqlite::Result<Value> {
    let mut obj = serde_json::Map::new();
    obj.insert("event_key".into(), json!(row.get::<_, String>(0)?));
    obj.insert("item_key".into(), json!(row.get::<_, String>(1)?));
    obj.insert("source".into(), json!(row.get::<_, String>(2)?));
    obj.insert("title".into(), json!(row.get::<_, String>(3)?));
    obj.insert("status".into(), json!(row.get::<_, String>(4)?));
    obj.insert("created_unix_secs".into(), json!(row.get::<_, i64>(5)?));

    if let Some(ts) = delivered {
        obj.insert("delivered_unix_secs".into(), json!(ts));
    }

    Ok(Value::Object(obj))
}

fn read_pending_events(conn: &Connection) -> rusqlite::Result<(Vec<Value>, i64)> {
    let total = conn.query_row(
        &format!("SELECT COUNT(*) FROM lead_queue WHERE status IN ({LIVE_QUEUE_STATUSES})"),
        [],
        |row| row.get::<_, i64>(0),
    )?;

    let mut stmt = conn.prepare(&format!(
        "SELECT event_key, item_key, source, title, status, created_unix_secs \
         FROM lead_queue WHERE status IN ({LIVE_QUEUE_STATUSES}) \
         ORDER BY created_unix_secs ASC, id ASC LIMIT {PAGE_LIMIT}"
    ))?;

    let rows = stmt.query_map([], |row| queue_row_json(row, None))?;
    Ok((rows.collect::<rusqlite::Result<Vec<_>>>()?, total))
}

fn bump_max(map: &mut HashMap<String, i64>, key: &str, ts: i64) {
    map.entry(key.to_owned())
        .and_modify(|cur| *cur = (*cur).max(ts))
        .or_insert(ts);
}

fn read_resolution_times(conn: &Connection) -> rusqlite::Result<HashMap<String, i64>> {
    let mut resolved = HashMap::new();

    let mut thread_stmt = conn.prepare(
        "SELECT item_key, MAX(created_unix_secs) FROM threads WHERE status != 'seeded' GROUP BY item_key",
    )?;
    let thread_rows = thread_stmt.query_map([], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in thread_rows {
        let (key, ts) = row?;
        bump_max(&mut resolved, &key, ts);
    }

    let mut ev_stmt = conn.prepare(
        "SELECT event_key, item_key, received_unix_secs FROM events WHERE disposition != 'queued_for_lead'",
    )?;
    let ev_rows = ev_stmt.query_map([], |row| {
        Ok((
            row.get::<_, String>(0)?,
            row.get::<_, Option<String>>(1)?,
            row.get::<_, i64>(2)?,
        ))
    })?;
    for row in ev_rows {
        let (event_key, item_key, ts) = row?;
        if let Some(ref key) = item_key {
            bump_max(&mut resolved, key, ts);
        }
        if let Some(key) = parse_decision_item_key(&event_key) {
            bump_max(&mut resolved, key, ts);
        }
    }

    Ok(resolved)
}

fn read_sent_events(conn: &Connection) -> rusqlite::Result<(Vec<Value>, i64)> {
    // Linear scan over latest resolutions avoids correlated per-row event scans on large tables.
    let resolved = read_resolution_times(conn)?;
    let mut stmt = conn.prepare(
        "SELECT event_key, item_key, source, title, status, created_unix_secs, delivered_unix_secs \
         FROM lead_queue WHERE status = 'delivered' \
         ORDER BY COALESCE(delivered_unix_secs, created_unix_secs) DESC, id DESC",
    )?;

    let mut sent = Vec::new();
    let mut total: i64 = 0;
    let mut rows = stmt.query([])?;

    while let Some(row) = rows.next()? {
        let item_key: String = row.get(1)?;
        let created: i64 = row.get(5)?;
        let delivered: Option<i64> = row.get(6)?;
        let handoff_ts = delivered.unwrap_or(created);

        if resolved.get(&item_key).is_some_and(|&ts| ts >= handoff_ts) {
            continue;
        }

        total += 1;
        if sent.len() < PAGE_LIMIT {
            sent.push(queue_row_json(row, Some(delivered))?);
        }
    }

    Ok((sent, total))
}

fn read_events(conn: &Connection, has_queue: bool) -> rusqlite::Result<Vec<Value>> {
    // Live pending/starting rows belong in pending_events, so exclude them before the limit and
    // project terminal lead_queue statuses onto stale intake dispositions in events.
    let sql = if has_queue {
        format!(
            "SELECT e.event_key, COALESCE(e.item_key, q.item_key), e.source, e.received_unix_secs, \
                    CASE q.status \
                      WHEN 'delivered' THEN 'sent_to_lead' \
                      WHEN 'failed' THEN 'lead_failed' \
                      ELSE e.disposition \
                    END, \
                    q.title \
             FROM events e \
             LEFT JOIN lead_queue q ON q.event_key = e.event_key \
             WHERE q.status IS NULL OR q.status NOT IN ({LIVE_QUEUE_STATUSES}) \
             ORDER BY e.received_unix_secs DESC, e.rowid DESC LIMIT {EVENTS_LIMIT}"
        )
    } else {
        format!(
            "SELECT event_key, item_key, source, received_unix_secs, disposition, NULL \
             FROM events ORDER BY received_unix_secs DESC, rowid DESC LIMIT {EVENTS_LIMIT}"
        )
    };

    let mut stmt = conn.prepare(&sql)?;

    let rows = stmt.query_map([], |row| {
        Ok(json!({
            "event_key": row.get::<_, String>(0)?,
            "item_key": row.get::<_, Option<String>>(1)?,
            "source": row.get::<_, String>(2)?,
            "received_unix_secs": row.get::<_, i64>(3)?,
            "disposition": row.get::<_, String>(4)?,
            "title": row.get::<_, Option<String>>(5)?,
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

        // Keep the Pause kill switch working even if config.json was hand-edited and is invalid.
        let cfg = setup::load_config(&dir).ok().flatten();
        let target = pause_path(&dir, cfg.as_ref());
        std::fs::write(&target, format!("paused_at={}\n", swarm::now()))
            .map_err(|err| error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()))?;

        Ok(Json(
            read_snapshot(&app).unwrap_or_else(|_| fallback_pause_snapshot(&dir, true)),
        ))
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

        Ok(Json(
            read_snapshot(&app).unwrap_or_else(|_| fallback_pause_snapshot(&dir, false)),
        ))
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
