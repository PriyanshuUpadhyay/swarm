use super::*;
use axum::{Router, body::Bytes, extract::State as AxumState, http::HeaderMap, routing::post};
use std::sync::Arc;

pub(super) const BEARER: &str = "made-up-trigger-secret";

pub(super) async fn trigger(state: &State) -> (Arc<AtomicUsize>, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let path = state.path().join("receiver.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config["paperclip_api_url"] = json!(format!("http://{}", listener.local_addr().unwrap()));
    fs::write(path, config.to_string()).unwrap();
    let count = Arc::new(AtomicUsize::new(0));
    let app = Router::new()
        .route(
            "/api/routine-triggers/public/example-trigger/fire",
            post(fire),
        )
        .with_state((state.path().to_path_buf(), Arc::clone(&count)));
    let handle = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (count, handle)
}

async fn fire(
    AxumState((state, count)): AxumState<(PathBuf, Arc<AtomicUsize>)>,
    headers: HeaderMap,
    payload: Bytes,
) -> (axum::http::StatusCode, String) {
    let payload: Value = serde_json::from_slice(&payload).unwrap();
    count.fetch_add(1, Ordering::Relaxed);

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
async fn incomplete_wake_survives_restart_without_another_fire() {
    let state = State::new();
    let (calls, peer) = trigger(&state).await;
    let line = include_str!("../fixtures/state/events.jsonl")
        .lines()
        .next()
        .unwrap();
    let mut event: Value = serde_json::from_str(line).unwrap();
    event["delivery_id"] = json!(DELIVERY);
    event["item_key"] = json!("linear:example-issue");
    fs::write(
        state.path().join("events.jsonl"),
        format!("{event}\n{{\"part"),
    )
    .unwrap();

    let (url, server) = receiver_with_bearer(&state, Some(BEARER)).await;
    assert_eq!(
        deliver(&url, OTHER_DELIVERY, &issue("example-team"), SECRET).await,
        200
    );

    let events = state.events();
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(events.len(), 3);
    assert_eq!(events[1]["delivery_id"], DELIVERY);
    assert_eq!(events[1]["result"], "wake_unknown");
    assert_eq!(events[2]["result"], "wake_unknown");
    server.abort();
    peer.abort();
}
