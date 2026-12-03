use super::*;
use axum::{
    Router,
    body::Bytes,
    extract::State as AxumState,
    http::HeaderMap,
    routing::{get, post},
};
use std::sync::{Arc, Mutex};

pub(super) const BEARER: &str = "made-up-trigger-secret";

pub(super) async fn trigger(state: &State) -> (Arc<AtomicUsize>, JoinHandle<()>) {
    trigger_with_rows(state, Arc::default(), false).await
}

pub(super) async fn paperclip_listener(state: &State) -> TcpListener {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let path = state.path().join("receiver.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config["paperclip_api_url"] = json!(format!("http://{}", listener.local_addr().unwrap()));
    config["routine_id"] = json!("example-routine");
    fs::write(path, config.to_string()).unwrap();
    listener
}

async fn trigger_with_rows(
    state: &State,
    rows: Arc<Mutex<Vec<Value>>>,
    lose_first_reply: bool,
) -> (Arc<AtomicUsize>, JoinHandle<()>) {
    let listener = paperclip_listener(state).await;
    let count = Arc::new(AtomicUsize::new(0));

    let app = Router::new()
        .route(
            "/api/routine-triggers/public/example-trigger/fire",
            post(fire),
        )
        .route(
            "/api/health",
            get(|| async { r#"{"deploymentMode":"local_trusted"}"# }),
        );

    let app = app
        .route(
            "/api/routines/example-routine",
            get(|| async {
                r#"{"id":"example-routine","triggers":[{"publicId":"example-trigger"}]}"#
            }),
        )
        .route(
            "/api/routines/example-routine/runs",
            get(move || {
                let rows = serde_json::to_string(&*rows.lock().unwrap()).unwrap();
                std::future::ready(rows)
            }),
        );

    let app = app.with_state((
        state.path().to_path_buf(),
        Arc::clone(&count),
        lose_first_reply,
    ));

    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (count, handle)
}

async fn fire(
    AxumState((state, count, lose_first_reply)): AxumState<(PathBuf, Arc<AtomicUsize>, bool)>,
    headers: HeaderMap,
    payload: Bytes,
) -> (axum::http::StatusCode, String) {
    let payload: Value = serde_json::from_slice(&payload).unwrap();
    let previous = count.fetch_add(1, Ordering::Relaxed);

    assert_eq!(headers["authorization"], format!("Bearer {BEARER}"));

    let text = fs::read_to_string(state.join("events.jsonl")).unwrap();
    let line: Value = serde_json::from_str(text.lines().last().unwrap()).unwrap();
    assert_eq!(line["result"], "waking");
    assert_eq!(
        line["delivery_id"],
        headers["idempotency-key"].to_str().unwrap()
    );

    assert_eq!(
        payload,
        json!({"source": "linear", "item_key": "linear:example-issue", "action": "created"})
    );
    if lose_first_reply && previous == 0 {
        return (axum::http::StatusCode::ACCEPTED, String::new());
    }

    (
        axum::http::StatusCode::ACCEPTED,
        json!({"status":"issue_created", "id":"routine-run", "linkedIssueId":"paperclip-issue"})
            .to_string(),
    )
}

#[tokio::test]
async fn one_durable_wake_per_item_across_redelivery_and_restart() {
    let state = State::new();
    let (calls, peer) = trigger(&state).await;
    let (url, server) = receiver_with_bearer(&state, Some(BEARER)).await;
    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), SECRET).await,
        200
    );
    server.abort();
    let _ = server.await;

    let (url, server) = receiver_with_bearer(&state, Some(BEARER)).await;
    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), SECRET).await,
        200
    );
    assert_eq!(
        deliver(&url, OTHER_DELIVERY, &issue("example-team"), SECRET).await,
        200
    );

    let events = state.events();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(events.len(), 4);
    assert_eq!(events[1]["result"], "run_started");
    assert_eq!(events[2]["result"], "duplicate");
    assert_eq!(events[2]["duplicate"], true);
    assert_eq!(events[3]["result"], "added_to_run");
    assert_eq!(events[3]["routine_run_id"], "routine-run");
    assert_eq!(events[3]["issue_id"], "paperclip-issue");
    server.abort();
    peer.abort();
}

#[tokio::test]
async fn incomplete_wake_stays_parked_until_a_verified_resolution() {
    let state = State::new();
    let rows = Arc::new(Mutex::new(vec![json!({
        "id":"other-routine-run",
        "idempotencyKey":OTHER_DELIVERY,
        "triggerPayload":{"source":"linear","item_key":"linear:example-issue"},
    })]));

    let (calls, peer) = trigger_with_rows(&state, Arc::clone(&rows), true).await;
    let (url, server) = receiver_with_bearer(&state, Some(BEARER)).await;
    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), SECRET).await,
        200
    );
    server.abort();
    let _ = server.await;

    // Model a crash before the outcome line reached disk. Preserve the real waking line.
    let journal = state.path().join("events.jsonl");
    let text = fs::read_to_string(&journal).unwrap();
    let waking = text.lines().next().unwrap();
    fs::write(journal, format!("{waking}\n{{\"part")).unwrap();
    fs::remove_file(state.path().join("needs-you.json")).unwrap();

    let (url, server) = receiver_with_bearer(&state, Some(BEARER)).await;
    assert_eq!(
        deliver(&url, OTHER_DELIVERY, &issue("example-team"), SECRET).await,
        200
    );

    let events = state.events();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(events.len(), 3);
    assert_eq!(events[1]["delivery_id"], DELIVERY);
    assert_eq!(events[1]["result"], "wake_unknown");
    assert_eq!(events[2]["result"], "wake_unknown");
    let id = format!("linear:{DELIVERY}:wake_unknown");
    let entries = paperclip_flow::needs::list(state.path()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["id"], id);
    assert!(entries[0]["handled_unix_secs"].is_null());

    let resolve = || {
        let dir = state.path().to_path_buf();
        tokio::task::spawn_blocking(move || {
            std::process::Command::new(env!("CARGO_BIN_EXE_flow-watchdog"))
                .arg("--state-dir")
                .arg(dir)
                .args(["resolve", "linear", DELIVERY, "no-run"])
                .output()
                .unwrap()
        })
    };
    assert!(!resolve().await.unwrap().status.success());
    let requests = state.path().join("wake-resolutions");
    assert!(!requests.exists());

    rows.lock().unwrap().clear();
    let accepted = resolve().await.unwrap();
    assert!(
        accepted.status.success(),
        "{}",
        String::from_utf8_lossy(&accepted.stderr)
    );
    let request = requests.join(format!("linear-{DELIVERY}.json"));
    let retry = fs::read(&request).unwrap();
    let bad = requests.join("linear-bad.json");
    fs::write(&bad, "{").unwrap();
    let rejected = requests.join("rejected");
    fs::write(&rejected, "not a directory").unwrap();
    let stale = requests.join(format!("linear-{OTHER_DELIVERY}.json"));
    let mut old: Value = serde_json::from_slice(&retry).unwrap();
    old["delivery_id"] = json!(OTHER_DELIVERY);
    fs::write(&stale, old.to_string()).unwrap();

    let next = "e6318d78-fe6d-4ac1-b2f6-de7512b77c30";
    assert_eq!(
        deliver(&url, next, &issue("example-team"), SECRET).await,
        200
    );
    assert_eq!(calls.load(Ordering::Relaxed), 2);

    let events = state.events();
    assert_eq!(events[3]["delivery_id"], DELIVERY);
    assert_eq!(events[3]["result"], "wake_failed");
    assert_eq!(events.last().unwrap()["result"], "run_started");

    assert!(!request.exists());
    assert!(bad.exists());
    assert!(!stale.exists());
    let entries = paperclip_flow::needs::list(state.path()).unwrap();
    assert!(entries[0]["handled_unix_secs"].is_u64());

    fs::remove_file(&rejected).unwrap();
    fs::write(&request, retry).unwrap();
    assert_eq!(
        deliver(&url, next, &issue("example-team"), SECRET).await,
        200
    );
    assert!(!request.exists());
    assert_eq!(state.events().len(), events.len() + 1);
    assert_eq!(calls.load(Ordering::Relaxed), 2);
    assert!(
        bad.exists(),
        "failed quarantine retried on intake before the tick"
    );

    tokio::time::timeout(Duration::from_secs(6), async {
        while bad.exists() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("the receiver did not retry quarantine on its tick");
    assert_eq!(fs::read(rejected.join("linear-bad.json")).unwrap(), b"{");
    server.abort();
    peer.abort();
}
