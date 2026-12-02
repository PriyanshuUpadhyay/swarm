use super::*;
use std::{
    future::pending,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};
use tokio::{
    sync::{Notify, oneshot},
    task::JoinHandle,
    time::{advance, pause, resume, sleep},
};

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

async fn wait_for_state(state: &StateDir, expected: &str) {
    timeout(TEST_WAIT, async {
        while state.sources()["slack"]["state"] != expected {
            sleep(POLL).await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        let found = &state.sources()["slack"]["state"];
        panic!("Slack did not report {expected}: {found}");
    });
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

async fn start_reconnecting(
    app: Router,
    receiver: Receiver,
    make_client: impl FnMut() -> io::Result<Client> + Send + 'static,
) -> (JoinHandle<()>, JoinHandle<io::Result<()>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let open_url = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let serve = tokio::spawn(async move {
        let peer = Peer {
            open_url: &open_url,
            valid_socket: |_| panic!("failed opens return no socket"),
        };
        serve_peer(&receiver, &peer, make_client).await
    });
    (server, serve)
}

#[tokio::test]
async fn slack_reports_down_and_retries_after_client_build_failure() {
    let state = StateDir::new();
    let opened = Arc::new(Notify::new());
    let notify = Arc::clone(&opened);
    let app = Router::new().fallback(post(move || {
        notify.notify_one();
        std::future::ready(StatusCode::INTERNAL_SERVER_ERROR)
    }));
    let mut first = true;
    let (server, serve) = start_reconnecting(app, configured(&state), move || {
        if std::mem::take(&mut first) {
            Err(io::Error::other("test client build failure"))
        } else {
            http::client()
        }
    })
    .await;

    wait_for_state(&state, "down").await;
    assert!(state.sources()["slack"]["last_error"].is_string());
    assert!(timeout(Duration::ZERO, opened.notified()).await.is_err());
    elapse_backoff(1, opened.notified()).await;
    serve.abort();
    server.abort();
}

#[tokio::test]
async fn slack_reports_token_refused_and_retries() {
    let state = StateDir::new();
    let retried = Arc::new(Notify::new());
    let notify = Arc::clone(&retried);
    let first = Arc::new(AtomicBool::new(true));
    let app = Router::new().fallback(post(move |headers: HeaderMap| {
        assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
        if !first.swap(false, Ordering::Relaxed) {
            notify.notify_one();
        }
        std::future::ready(r#"{"ok":false,"error":"invalid_auth"}"#)
    }));
    let (server, serve) = start_reconnecting(app, configured(&state), http::client).await;

    wait_for_state(&state, "token_refused").await;
    elapse_backoff(1, retried.notified()).await;
    let sources = state.sources();
    assert_eq!(sources["slack"]["state"], "token_refused");
    assert!(sources["slack"]["last_event_unix_secs"].is_null());
    assert!(!sources.to_string().contains(TOKEN));
    serve.abort();
    server.abort();
}

#[test]
fn slack_backoff_caps_at_five_minutes() {
    let limit = (0..u64::BITS).fold(BASE_BACKOFF_MS, |backoff, _| next_backoff(backoff));
    assert_eq!(Duration::from_millis(limit), Duration::from_secs(5 * 60));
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
            http::client,
        )
        .await
    });

    timeout(TEST_WAIT, ready).await.unwrap().unwrap();
    assert_eq!(state.sources()["slack"]["state"], "listening");
    skip_time(120).await;
    wait_for_state(&state, "down").await;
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
            http::client,
        )
        .await
    });

    wait_for_state(&state, "down").await;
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
            serve_peer(&receiver, &peer, http::client)
        )
    });

    wait_for_state(&state, "down").await;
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
