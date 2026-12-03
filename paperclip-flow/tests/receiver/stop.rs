use super::*;

#[tokio::test]
async fn stopped_delivery_is_ignored_and_stays_seen_after_restart() {
    let state = State::new();
    let stopped = state.path().join("stopped.json");
    fs::write(&stopped, b"{\"at_unix_secs\":1}").unwrap();
    let (calls, peer) = wake::trigger(&state).await;
    let (url, server) = receiver_with_bearer(&state, Some(wake::BEARER)).await;
    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), SECRET).await,
        200
    );
    server.abort();
    let _ = server.await;
    fs::remove_file(&stopped).unwrap();

    let (url, server) = receiver_with_bearer(&state, Some(wake::BEARER)).await;
    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), SECRET).await,
        200
    );
    let events = state.events();
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["result"], "ignored_stopped");
    assert_eq!(events[0]["delivery_id"], DELIVERY);
    assert_eq!(events[1]["result"], "duplicate");
    server.abort();
    peer.abort();
}

#[tokio::test]
async fn in_flight_wake_keeps_one_result_across_stop_and_turn_on() {
    use axum::{Router, routing::post};
    use paperclip_flow::killswitch;
    use std::sync::Arc;
    use tokio::{sync::Notify, time::timeout};

    let state = State::new();
    let listener = wake::paperclip_listener(&state).await;
    let origin = format!("http://{}", listener.local_addr().unwrap());

    let sent = Arc::new(Notify::new());
    let answer = Arc::new(Notify::new());
    let app = Router::new().fallback(post({
        let sent = Arc::clone(&sent);
        let answer = Arc::clone(&answer);
        move || async move {
            sent.notify_one();
            answer.notified().await;
            (
                axum::http::StatusCode::ACCEPTED,
                r#"{"status":"issue_created","id":"routine","linkedIssueId":"issue"}"#,
            )
        }
    }));

    let peer = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let (url, receiver) = receiver_with_bearer(&state, Some(wake::BEARER)).await;
    let delivery =
        tokio::spawn(async move { deliver(&url, DELIVERY, &issue("example-team"), SECRET).await });
    timeout(Duration::from_millis(800), sent.notified())
        .await
        .unwrap();
    let events = state.events();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["result"], "waking");
    assert_eq!(events[0]["wake_paperclip_api_url"], origin);
    assert_eq!(events[0]["wake_routine_trigger_id"], "example-trigger");

    let dir = state.path().to_path_buf();
    tokio::task::spawn_blocking(move || {
        killswitch::stop(&dir).unwrap();
        killswitch::turn_on(&dir).unwrap();
    })
    .await
    .unwrap();

    answer.notify_one();
    assert_eq!(
        timeout(Duration::from_millis(800), delivery)
            .await
            .unwrap()
            .unwrap(),
        200
    );

    let events = state.events();
    assert_eq!(events.len(), 2);
    assert_eq!(events[1]["result"], "run_started");
    assert_eq!(events[1]["delivery_id"], DELIVERY);
    assert!(events[1].get("wake_paperclip_api_url").is_none());
    assert!(!state.path().join("stopped.json").exists());
    receiver.abort();
    peer.abort();
}
