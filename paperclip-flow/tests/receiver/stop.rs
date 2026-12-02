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
