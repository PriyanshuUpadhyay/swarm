use super::*;
use std::{
    future::pending,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::sync::{Notify, oneshot};
use tokio::time::{advance, pause, resume, sleep};

const TEST_WAIT: Duration = Duration::from_millis(400);
const POLL: Duration = Duration::from_millis(5);

fn configured(state: &StateDir) -> Receiver {
    fs::write(
        state.path().join("receiver.json"),
        include_bytes!("../../../../tests/fixtures/state/receiver.json"),
    )
    .unwrap();
    Receiver::open(state.path(), || {
        Ok(Credentials {
            slack_app_token: Some(TOKEN.into()),
            linear_secret: Some("made-up-linear-secret".into()),
            ..Default::default()
        })
    })
    .unwrap()
}

async fn wait_for_down(state: &StateDir) {
    timeout(TEST_WAIT, async {
        while state.sources()["slack"]["state"] != "down" {
            sleep(POLL).await;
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

async fn elapse_backoff(seconds: u64, opened: impl Future<Output = ()>) {
    let deadline = std::time::Instant::now() + TEST_WAIT;
    tokio::pin!(opened);
    loop {
        assert!(
            std::time::Instant::now() < deadline,
            "Slack did not open another connection"
        );
        skip_time(seconds).await;
        tokio::select! {
            () = &mut opened => break,
            () = sleep(POLL) => (),
        }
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
    });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = StateDir::new();
    let receiver = configured(&state);
    let first = Arc::new(AtomicBool::new(true));
    let reopened = Arc::new(Notify::new());
    let notify = Arc::clone(&reopened);

    let app = Router::new().fallback(post(move || {
        let first = first.swap(false, Ordering::Relaxed);
        let socket = socket.clone();
        let notify = Arc::clone(&notify);
        async move {
            if first {
                json!({"ok":true,"url":socket}).to_string()
            } else {
                notify.notify_one();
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
    elapse_backoff(1, reopened.notified()).await;
    serve.abort();
    server.abort();
    ws.abort();
}

#[tokio::test]
async fn slack_waits_for_retry_after_before_opening_again() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = StateDir::new();
    let receiver = configured(&state);
    let reopened = Arc::new(Notify::new());
    let notify = Arc::clone(&reopened);
    let times = Arc::new(Mutex::new(Vec::new()));
    let opens = Arc::clone(&times);

    let app = Router::new().fallback(post(move || {
        let mut opens = opens.lock().unwrap();
        opens.push(Instant::now());
        if opens.len() == 1 {
            std::future::ready((StatusCode::TOO_MANY_REQUESTS, [("retry-after", "5")]))
        } else {
            notify.notify_one();
            std::future::ready((StatusCode::UNAUTHORIZED, [("retry-after", "0")]))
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
    elapse_backoff(1, reopened.notified()).await;

    let times = times.lock().unwrap();
    assert!(times[1] - times[0] >= Duration::from_secs(5));
    serve.abort();
    server.abort();
}

#[tokio::test]
async fn slack_caps_retry_after_at_fifteen_minutes() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let open_url = format!("http://{}", listener.local_addr().unwrap());
    let app = Router::new().fallback(post(|| async {
        (
            StatusCode::TOO_MANY_REQUESTS,
            [("retry-after", "4000000000")],
        )
    }));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let peer = Peer {
        open_url: &open_url,
        valid_socket: |_| panic!("a failed open returns no socket"),
    };

    let result = timeout(TEST_WAIT, connect(&http::client().unwrap(), TOKEN, &peer))
        .await
        .unwrap();
    assert!(matches!(
        result,
        Err(SessionError::RateLimited(delay)) if delay == Duration::from_secs(15 * 60)
    ));
    server.abort();
}

#[tokio::test]
async fn linear_keeps_serving_during_repeated_slack_failures() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let open_url = format!("http://{}", listener.local_addr().unwrap());
    let linear = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let linear_url = format!("http://{}/linear", linear.local_addr().unwrap());
    let state = StateDir::new();
    let receiver = configured(&state);
    let reopened = Arc::new(Notify::new());
    let notify = Arc::clone(&reopened);
    let count = Arc::new(AtomicUsize::new(0));

    let app = Router::new().fallback(post(move || {
        if count.fetch_add(1, Ordering::Relaxed) == 6 {
            notify.notify_one();
        }
        std::future::ready(StatusCode::INTERNAL_SERVER_ERROR)
    }));

    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let serve = tokio::spawn(async move {
        let peer = Peer {
            open_url: &open_url,
            valid_socket: |_| panic!("failed opens return no socket"),
        };
        tokio::try_join!(
            receiver.clone().serve_linear(linear),
            serve_peer(&receiver, &peer)
        )
    });

    wait_for_down(&state).await;
    elapse_backoff(300, reopened.notified()).await;
    let result = timeout(TEST_WAIT, http::client().unwrap().get(linear_url).send())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.status(), StatusCode::METHOD_NOT_ALLOWED);
    assert_eq!(state.sources()["linear"]["state"], "listening");
    assert_eq!(state.sources()["slack"]["state"], "down");
    serve.abort();
    server.abort();
}
