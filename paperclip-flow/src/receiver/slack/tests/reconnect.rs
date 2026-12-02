use super::*;
use std::{
    future::pending,
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::sync::{Notify, oneshot};
use tokio::time::{advance, pause, resume, sleep};

const TEST_WAIT: Duration = Duration::from_millis(400);

fn configured(state: &StateDir) -> Receiver {
    fs::write(
        state.path().join("receiver.json"),
        include_bytes!("../../../../tests/fixtures/state/receiver.json"),
    )
    .unwrap();
    Receiver::open(state.path(), || {
        Ok(Credentials {
            slack_app_token: Some(TOKEN.into()),
            ..Default::default()
        })
    })
    .unwrap()
}

async fn wait_for_down(state: &StateDir) {
    timeout(TEST_WAIT, async {
        while state.sources()["slack"]["state"] != "down" {
            sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("Slack remained listening");
}

async fn skip_time(seconds: u64) {
    pause();
    advance(Duration::from_secs(seconds)).await;
    resume();
}

async fn elapse_backoff(serve: &tokio::task::JoinHandle<io::Result<()>>, seconds: u64) {
    let wall_deadline = std::time::Instant::now() + TEST_WAIT;
    while !serve.is_finished() {
        assert!(
            std::time::Instant::now() < wall_deadline,
            "Slack retry loop did not return"
        );
        skip_time(seconds).await;
        sleep(Duration::from_millis(5)).await;
    }
}

#[tokio::test]
async fn slack_reconnects_after_two_minutes_without_a_frame() {
    let ws_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let socket = format!("ws://{}/fake-ticket", ws_listener.local_addr().unwrap());
    let (pong, ready) = oneshot::channel();
    let ws = tokio::spawn(async move {
        let (stream, _) = ws_listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        ws.send(Message::Text(r#"{"type":"hello"}"#.into()))
            .await
            .unwrap();
        ws.send(Message::Ping(vec![1].into())).await.unwrap();
        assert!(matches!(ws.next().await, Some(Ok(Message::Pong(_)))));
        pong.send(()).unwrap();
        pending::<()>().await;
        drop(ws);
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = StateDir::new();
    let receiver = configured(&state);
    let first = Arc::new(AtomicBool::new(true));
    let app = Router::new().fallback(post(move || {
        let first = first.swap(false, Ordering::Relaxed);
        let socket = socket.clone();
        async move {
            if first {
                json!({"ok":true,"url":socket}).to_string()
            } else {
                r#"{"ok":false,"error":"invalid_auth"}"#.into()
            }
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let serve = tokio::spawn(async move {
        serve_peer(
            &receiver,
            &Peer {
                open_url: &format!("http://{addr}"),
                valid_socket: |url| url.scheme() == "ws" && url.host_str() == Some("127.0.0.1"),
            },
        )
        .await
    });

    timeout(TEST_WAIT, ready).await.unwrap().unwrap();
    assert_eq!(state.sources()["slack"]["state"], "listening");
    skip_time(120).await;
    wait_for_down(&state).await;
    elapse_backoff(&serve, 1).await;

    serve.await.unwrap().unwrap();
    assert_eq!(state.sources()["slack"]["state"], "token_refused");
    server.abort();
    ws.abort();
}

#[tokio::test]
async fn slack_waits_for_retry_after_before_opening_again() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = StateDir::new();
    let receiver = configured(&state);
    let second = Arc::new(Notify::new());
    let opened = Arc::clone(&second);
    let first = Arc::new(AtomicBool::new(true));
    let app = Router::new().fallback(post(move || {
        let first = first.swap(false, Ordering::Relaxed);
        let opened = Arc::clone(&opened);
        async move {
            if first {
                (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "5")])
            } else {
                opened.notify_one();
                (StatusCode::UNAUTHORIZED, [("retry-after", "0")])
            }
        }
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let serve = tokio::spawn(async move {
        serve_peer(
            &receiver,
            &Peer {
                open_url: &format!("http://{addr}"),
                valid_socket: |_| panic!("failed opens return no socket"),
            },
        )
        .await
    });

    wait_for_down(&state).await;
    skip_time(3).await;
    assert!(
        timeout(Duration::from_millis(100), second.notified())
            .await
            .is_err()
    );
    skip_time(2).await;

    timeout(TEST_WAIT, serve).await.unwrap().unwrap().unwrap();
    assert_eq!(state.sources()["slack"]["state"], "token_refused");
    server.abort();
}

#[tokio::test]
async fn slack_gives_up_after_repeated_failed_sessions() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = StateDir::new();
    let receiver = configured(&state);
    let opens = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&opens);
    let app = Router::new().fallback(post(move || {
        count.fetch_add(1, Ordering::Relaxed);
        async { StatusCode::INTERNAL_SERVER_ERROR }
    }));

    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let serve = tokio::spawn(async move {
        serve_peer(
            &receiver,
            &Peer {
                open_url: &format!("http://{addr}"),
                valid_socket: |_| panic!("failed opens return no socket"),
            },
        )
        .await
    });

    wait_for_down(&state).await;
    elapse_backoff(&serve, 60).await;

    assert!(serve.await.unwrap().is_err());
    assert!(opens.load(Ordering::Relaxed) > 1);
    assert_eq!(state.sources()["slack"]["state"], "down");
    server.abort();
}
