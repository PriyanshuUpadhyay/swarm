use super::*;
use crate::receiver::Source;
use axum::{Router, routing::post};
use std::sync::{
    Arc,
    atomic::{AtomicUsize, Ordering},
};
use tokio::net::TcpListener;

async fn peer(reply: (StatusCode, &'static str)) -> (Trigger, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = TriggerSettings {
        routine_trigger_id: "example-trigger".into(),
        paperclip_api_url: format!("http://{}", listener.local_addr().unwrap()),
        routine_id: None,
    };
    let hits = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&hits);
    let app = Router::new().fallback(post(move || async move {
        count.fetch_add(1, Ordering::Relaxed);
        reply
    }));
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (Trigger::new(&config, "made-up-bearer").unwrap(), hits)
}

#[tokio::test]
async fn wake_with_less_than_two_seconds_left_sends_nothing() {
    let (trigger, hits) = peer((
        StatusCode::ACCEPTED,
        r#"{"status":"issue_created","id":"run","linkedIssueId":"issue"}"#,
    ))
    .await;
    let mut event = Event::new(Source::Linear, Some("delivery".into()), 0);

    trigger
        .fire(&mut event, Instant::now() + CALL_LIMIT / 2)
        .await;

    assert!(matches!(event.result, EventResult::WakeFailed));
    assert_eq!(hits.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn a_closed_loopback_trigger_port_is_a_failed_wake() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = TriggerSettings {
        routine_trigger_id: "example-trigger".into(),
        paperclip_api_url: format!("http://{}", listener.local_addr().unwrap()),
        routine_id: None,
    };
    drop(listener);
    let trigger = Trigger::new(&config, "made-up-bearer").unwrap();
    let mut event = Event::new(Source::Linear, Some("delivery".into()), 0);

    tokio::time::timeout(
        Duration::from_millis(800),
        trigger.fire(
            &mut event,
            Instant::now() + CALL_LIMIT + Duration::from_secs(1),
        ),
    )
    .await
    .unwrap();

    assert!(matches!(event.result, EventResult::WakeFailed));
}

#[tokio::test]
async fn definite_paperclip_refusals_are_failed_wakes() {
    for reply in [
        (StatusCode::CONFLICT, ""),
        (StatusCode::ACCEPTED, r#"{"status":"failed"}"#),
        (StatusCode::ACCEPTED, r#"{"status":"test_received"}"#),
        (
            StatusCode::ACCEPTED,
            r#"{"status":"skipped","linkedIssueId":null}"#,
        ),
    ] {
        let (trigger, hits) = peer(reply).await;
        let mut event = Event::new(Source::Linear, Some("delivery".into()), 0);

        tokio::time::timeout(
            Duration::from_millis(800),
            trigger.fire(
                &mut event,
                Instant::now() + CALL_LIMIT + Duration::from_secs(1),
            ),
        )
        .await
        .unwrap();

        assert!(matches!(event.result, EventResult::WakeFailed));
        assert_eq!(hits.load(Ordering::Relaxed), 1);
    }
}
