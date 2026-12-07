//! Shared server test support.

use super::*;

pub(super) async fn json_request(app: &App, path: &str, body: Option<Value>) -> (u16, Value) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpStream;

    tokio::time::timeout(Duration::from_secs(1), async {
        let addr = format!("127.0.0.1:{}", app.port);
        let mut stream = TcpStream::connect(&addr).await.unwrap();
        let method = if body.is_some() { "POST" } else { "GET" };
        let body = body.map_or_else(String::new, |body| body.to_string());
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            app.token, body.len()
        );

        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        let (headers, body) = reply.split_once("\r\n\r\n").unwrap();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, serde_json::from_str(body).unwrap())
    })
    .await
    .expect("JSON route returned a response")
}

pub(super) fn client(keys: &[(&str, u64)]) -> Client {
    Client {
        queue: VecDeque::new(),
        waker: None,
        keys: keys
            .iter()
            .map(|(key, from)| (key.to_string(), *from))
            .collect(),
    }
}

pub(super) fn new_test_session(db: &rusqlite::Connection, chair: Option<(&str, &str)>) -> String {
    swarm::store::create_session(
        db,
        swarm::message::TalkMode::Lane,
        Path::new(env!("CARGO_MANIFEST_DIR")),
        chair,
        Some("tmux-swarm"),
    )
    .unwrap()
}

pub(super) fn new_linked_test_session(
    db: &rusqlite::Connection,
    predecessor: &str,
    chair: Option<(&str, &str)>,
) -> String {
    let leaf = new_test_session(db, chair);
    swarm::store::continue_session(db, &leaf, predecessor).unwrap();
    leaf
}

pub(super) struct Fixture {
    pub(super) app: App,
    pub(super) dir: PathBuf,
    pub(super) session: String,
    pub(super) log: PathBuf,
}

const WORKER_ENV: &str = "SWARM_TEST_WORKER";

pub(super) fn worker_child(test: &str) -> std::process::Command {
    let mut command = std::process::Command::new(std::env::current_exe().unwrap());
    command
        .args(["--exact", test, "--nocapture"])
        .env_clear()
        .env(WORKER_ENV, real_cli());
    command
}

pub(super) fn real_cli() -> &'static Path {
    static WORKER: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    WORKER.get_or_init(|| {
        let Some(path) = std::env::var_os(WORKER_ENV).map(PathBuf::from) else {
            return build_worker();
        };
        assert!(
            path.is_file(),
            "{WORKER_ENV} must name a file ({}); build it with cargo build --features serve --bin swarm",
            path.display()
        );
        path
    })
}

// Cargo supplies CARGO_BIN_EXE_swarm only to integration tests. A bin-only
// test run may not have built the CLI, so ask Cargo for the current artifact.
fn build_worker() -> PathBuf {
    let output = std::process::Command::new(env!("CARGO"))
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .args([
            "build",
            "--features",
            "serve",
            "--bin",
            "swarm",
            "--message-format=json",
        ])
        .output()
        .expect("run Cargo to build the serve test worker");

    assert!(
        output.status.success(),
        "cannot build the serve test worker: {}{}",
        String::from_utf8_lossy(&output.stderr),
        String::from_utf8_lossy(&output.stdout)
    );

    String::from_utf8_lossy(&output.stdout)
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line).ok())
        .filter(|message| {
            message["reason"] == "compiler-artifact" && message["target"]["name"] == "swarm"
        })
        .find_map(|message| message["executable"].as_str().map(PathBuf::from))
        .expect("Cargo did not report the swarm executable")
}

impl Fixture {
    /// A new chat in `src`, a folder of the workspace that the owner archived (the crate root).
    pub(super) fn chat_in_archived_workspace(&self) -> String {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let chat = swarm::store::create_session(
            &swarm::store::open(&self.app.root.join("swarm.db")).unwrap(),
            swarm::message::TalkMode::Lane,
            &root.join("src"),
            Some(("claude", "inner")),
            Some("tmux-swarm"),
        )
        .unwrap();
        choices_store::update(&self.app.root, None, |owner, _| {
            owner.archived.insert(root.to_string_lossy().into_owned());
            Ok(())
        })
        .unwrap();
        chat
    }
    pub(super) fn new() -> Self {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tmp/web-pilot")
            .join(format!("serve-unit-{}", uuid::Uuid::now_v7()));
        Self::at(dir)
    }
    pub(super) fn at(dir: PathBuf) -> Self {
        let root = dir.join("home/.swarm");
        std::fs::create_dir_all(&root).unwrap();
        let executable = swarm::adapter::shell_line(&[real_cli().to_string_lossy().into_owned()]);
        std::fs::create_dir_all(root.join("adapters")).unwrap();
        // Adapter callbacks must run the CLI, not this unit test harness.
        std::fs::write(
            root.join("adapters/tmux-swarm.conf"),
            swarm::adapter::shipped("tmux-swarm")
                .unwrap()
                .replace("\"$SWARM_EXE\"", &executable),
        )
        .unwrap();

        let log = dir.join("chair.jsonl");
        std::fs::copy(
            Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("tests/fixtures/provider-logs/claude-chair-run.jsonl"),
            &log,
        )
        .unwrap();
        std::fs::write(root.join("swarm-home"), "swarm\n").unwrap();
        let connection = swarm::store::open(&root.join("swarm.db")).unwrap();
        let session = new_test_session(&connection, Some(("claude", "synthetic")));
        swarm::store::set_chair_log(&connection, &session, &log).unwrap();
        swarm::store::add_agent(&connection, &session, "worker", "chat").unwrap();

        let (actions, action_queue) = mpsc::channel(64);
        let app = Arc::new(Server {
            root,
            flow_clock: None,
            flow_paperclip: Default::default(),
            port: 1,
            ui: true,
            token: "test".into(),
            assets: None,
            dev_origin: None,

            hub: Mutex::new(Hub {
                version: 1,
                agents: json!({}),
                streams: HashMap::new(),
                followers: HashMap::new(),
                retiring: HashMap::new(),
                row_cache: VecDeque::new(),
                starts_done: VecDeque::new(),
                starts_running: HashSet::new(),
            }),

            directories: Mutex::new(HashMap::new()),
            stopped: AtomicBool::new(false),
            cli: dir.join("action-cli"),
            actions,
            tree_cache: Mutex::new(TreeCache::default()),
            handoffs: Mutex::new(HashMap::new()),
            chat_create: tokio::sync::Mutex::new(()),
            worktree_locks: Mutex::new(HashMap::new()),
            usage_refresh: Mutex::new(HashMap::new()),
            commands: Mutex::new(HashMap::new()),
        });

        // Most row tests need no action worker and may not run inside a Tokio runtime.
        drop(action_queue);
        Self {
            app,
            dir,
            session,
            log,
        }
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.app.stopped.store(true, Ordering::Relaxed);
        std::fs::remove_dir_all(&self.dir).unwrap();
    }
}

pub(super) fn action_fixture() -> Fixture {
    action_fixture_at(Fixture::new())
}

pub(super) fn action_fixture_at(mut fixture: Fixture) -> Fixture {
    use std::os::unix::fs::PermissionsExt;
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    connection
        .execute(
            "UPDATE session SET adapter = 'tmux-swarm' WHERE id = ?1",
            [&fixture.session],
        )
        .unwrap();
    swarm::store::add_agent(&connection, &fixture.session, "orchestrator", "chat").unwrap();
    let cli = &fixture.app.cli;
    let new_id = uuid::Uuid::now_v7();
    std::fs::write(cli, format!(r#"#!/bin/sh
printf '%s\n' "$SWARM_ADAPTER|${{SWARM_SESSION_ID-}}|${{SWARM_AGENT_ID-}}|$PWD|$*" >> "$SWARM_HOME/actions"
case "$1 $2" in
  'session new') printf '%s\n' '{new_id}' ;;
  'launch orchestrator') printf 'fixture-pane\n' ;;
  'sessions --json') printf '%s\n' '{{"sessions":[{{"id":"archived","archivedAt":42}},{{"id":"active"}}]}}' ;;
  'doctor --json') printf '%s\n' '{{"schema":"swarm.doctor.v1","items":[]}}' ;;
  'setup '*) case "$3 $4" in
    '--plan --json') printf '%s\n' '{{"digest":"ab12","files":[],"conflicts":[],"skipped":[]}}' ;;
    '--digest dead') echo 'swarm: a file changed after the plan; check the plan again' >&2; exit 1 ;;
    '--digest beef') echo 'swarm: cannot write ~/.codex/config.toml' >&2; exit 1 ;;
    '--digest f00d') echo 'swarm: ~/.claude/skills/x changed after the link plan; swarm leaves it' >&2; exit 1 ;;
    '--digest cafe') echo 'swarm: ~/.codex/config.toml changed while swarm edited it; run the command again' >&2; exit 1 ;;
  esac ;;
  *) if [ "$1" = type ]; then cat > "$SWARM_HOME/text"; fi ;;
esac
"#)).unwrap();
    std::fs::set_permissions(cli, std::fs::Permissions::from_mode(0o755)).unwrap();
    let (actions, queue) = mpsc::channel(64);
    Arc::get_mut(&mut fixture.app).unwrap().actions = actions;
    start_action_queue(&fixture.app, queue);
    fixture
}

pub(super) async fn call_action(
    fixture: &Fixture,
    route: &str,
    body: Value,
) -> Result<Json<Value>, ApiError> {
    post_route(&fixture.app, route, body).await
}

pub(super) async fn post_route(
    app: &App,
    route: &str,
    body: Value,
) -> Result<Json<Value>, ApiError> {
    async fn send(
        mut router: impl axum::ServiceExt<Request, Response = Response, Error = Infallible>,
        request: Request,
    ) -> Response {
        router.call(request).await.unwrap()
    }
    let request = Request::builder()
        .method(Method::POST)
        .uri(route)
        .header(header::HOST, format!("127.0.0.1:{}", app.port))
        .header(header::AUTHORIZATION, format!("Bearer {}", app.token))
        .header(header::CONTENT_TYPE, "application/json")
        .body(HttpBody::from(body.to_string()))
        .unwrap();
    let response = send(router(app.clone()), request).await;
    let (parts, body) = response.into_parts();
    let value =
        serde_json::from_slice(&axum::body::to_bytes(body, usize::MAX).await.unwrap()).unwrap();
    if parts.status.is_success() {
        Ok(Json(value))
    } else {
        Err(ApiError {
            status: parts.status,
            body: Json(value),
        })
    }
}

/// Calls `/api/chat/new` and waits for its start to end. Returns the `done` frame, which names
/// the session and its folder, or the start's error as a 502, as a refused request returns its own.
pub(super) async fn start_chat(fixture: &Fixture, body: Value) -> Result<Value, ApiError> {
    let id = uuid::Uuid::new_v4().to_string();
    fixture
        .app
        .hub
        .lock()
        .unwrap()
        .streams
        .insert(id.clone(), client(&[]));

    let started = call_action(fixture, "/api/chat/new", body).await;
    let start = match started {
        Ok(reply) => reply.0["start"].as_str().unwrap().to_owned(),
        Err(err) => {
            fixture.app.hub.lock().unwrap().streams.remove(&id);
            return Err(err);
        }
    };

    let done = tokio::time::timeout(Duration::from_secs(60), async {
        loop {
            let frames: Vec<_> = {
                let mut hub = fixture.app.hub.lock().unwrap();
                hub.streams.get_mut(&id).unwrap().queue.drain(..).collect()
            };

            for frame in frames {
                let data: Value = serde_json::from_str(&frame.data).unwrap();
                if frame.name == "chat-start"
                    && data["start"] == start.as_str()
                    && data["step"] == "done"
                {
                    return data;
                }
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the chat start ended");

    fixture.app.hub.lock().unwrap().streams.remove(&id);
    if done["state"] == "completed" {
        Ok(done)
    } else {
        Err(error(
            StatusCode::BAD_GATEWAY,
            done["error"].as_str().unwrap_or_default(),
        ))
    }
}

pub(super) fn action_calls(fixture: &Fixture) -> String {
    std::fs::read_to_string(fixture.app.root.parent().unwrap().join("actions")).unwrap_or_default()
}

/// Waits until a SIGKILL'd process is gone; it stays visible to `kill -0` until it is reaped.
pub(super) async fn until_dead(pid: &str) {
    let alive = || {
        std::process::Command::new("/bin/kill")
            .args(["-0", pid])
            .stderr(std::process::Stdio::null())
            .status()
            .unwrap()
            .success()
    };
    tokio::time::timeout(Duration::from_secs(30), async {
        while alive() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("process {pid} still runs"));
}

pub(super) async fn until_cursor(app: &App, id: &str, key: &str, end: u64) {
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            if app.hub.lock().unwrap().streams[id].keys[key] == end {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
}
pub(super) async fn row_page(
    fixture: &Fixture,
    tail: u16,
    before: Option<u64>,
) -> Result<Value, ApiError> {
    transcript_rows(
        State(fixture.app.clone()),
        Query(RowsQuery {
            session: fixture.session.clone(),
            agent: "chair".into(),
            tail,
            before,
            older_cursor: None,
        }),
    )
    .await
    .map(|Json(value)| value)
}
pub(super) fn codex_line(number: usize) -> String {
    json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":format!("message-{number}")}]}}).to_string() + "\n"
}
pub(super) fn codex_log(fixture: &Fixture, count: usize) {
    std::fs::write(&fixture.log, (0..count).map(codex_line).collect::<String>()).unwrap();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    connection
        .execute(
            "UPDATE session SET chair_provider = 'codex' WHERE id = ?1",
            [&fixture.session],
        )
        .unwrap();
}
pub(super) fn row_texts(page: &Value) -> Vec<String> {
    page["rows"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["kind"] == "user")
        .map(|row| row["text"].as_str().unwrap().into())
        .collect()
}
pub(super) fn synthetic_event(number: usize, tools_only: bool) -> Value {
    if tools_only || number % 4 == 2 {
        json!({"type":"tool_call","tool_call_id":format!("tool-{number}"),"name":"Bash","input":{"command":"cargo test"},"status":"in_progress","meta":{"uuid":format!("call-{number}"),"timestamp":"2026-10-13T00:00:00Z"}})
    } else if number % 4 == 3 {
        json!({"type":"tool_call_update","tool_call_id":format!("tool-{}",number-1),"status":"completed","content":"test passed","meta":{"timestamp":"2026-10-13T00:00:01Z"}})
    } else {
        json!({"type":if number.is_multiple_of(4) {"user_message_chunk"} else {"agent_message_chunk"},"text":format!("message-{number}"),"meta":{"uuid":format!("message-{number}")}})
    }
}
pub(super) fn reference_delta(state: &mut ReaderRows, key: &str) -> Value {
    let rows = state.rows_full();
    let previous: HashMap<_, _> = state.last_rows.iter().map(|row| (&row.id, row)).collect();
    let upsert: Vec<_> = rows
        .iter()
        .filter(|row| previous.get(&row.id).is_none_or(|old| *old != *row))
        .cloned()
        .collect();
    let current: HashSet<_> = rows.iter().map(|row| &row.id).collect();
    let remove: Vec<_> = state
        .last_rows
        .iter()
        .filter(|row| !current.contains(&row.id))
        .map(|row| &row.id)
        .collect();
    let usage = view::usage(&state.records.values().cloned().collect::<Vec<_>>());
    let display = view::markdown::row_displays(&upsert);
    let patch = view::patch_wire::row_patches(&upsert);
    let find = view::find_wire::row_finds(&upsert);
    let images = view::image_paths::row_images(&upsert);
    let mut payload = json!({"key":key,"upsert":upsert,"remove":remove,"end_offset":state.end,"display":display,"patch":patch,"find":find,"images":images});
    if usage != state.last_usage {
        payload["usage"] = json!(usage);
    }
    state.last_usage = usage;
    state.remember_shown(&rows);
    state.last_rows = rows;
    payload
}
pub(super) fn queue_log(operation: &str, text: &str) -> String {
    json!({"type":"queue-operation","operation":operation,"content":text}).to_string() + "\n"
}
pub(super) fn pull_back_fixture(records: &str, after: &str) -> Fixture {
    let fixture = action_fixture();
    std::fs::write(&fixture.log, records).unwrap();
    std::fs::write(fixture.app.root.parent().unwrap().join("after"), after).unwrap();
    std::fs::write(
        &fixture.app.cli,
        format!(
            r#"#!/bin/sh
printf '%s\n' "$*" >> "$SWARM_HOME/actions"
if [ "$3" = Up ]; then cat "$SWARM_HOME/after" >> '{}'; fi
"#,
            fixture.log.display()
        ),
    )
    .unwrap();
    fixture
}
pub(super) async fn life_post(
    fixture: &Fixture,
    route: &str,
    body: Value,
) -> Result<Value, ApiError> {
    call_action(fixture, route, body).await.map(|v| v.0)
}
