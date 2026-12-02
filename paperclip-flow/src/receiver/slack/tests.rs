use super::*;
use crate::receiver::{Credentials, test_support::TempDir};
use axum::{Router, body::Bytes, http::HeaderMap, routing::post};
use std::{fs, path::Path};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;

mod invalid;
mod reconnect;

const TOKEN: &str = "made-up-app-token";
const ROUTINE_TOKEN: &str = "made-up-slack-test-trigger";
const ROOT_TS: &str = "1718200000.000100";

struct StateDir(TempDir);

impl StateDir {
    fn new() -> Self {
        Self(TempDir::new())
    }

    fn path(&self) -> &Path {
        self.0.path()
    }

    fn sources(&self) -> Value {
        serde_json::from_slice(&fs::read(self.path().join("sources.json")).unwrap()).unwrap()
    }

    fn events(&self) -> Vec<Value> {
        fs::read_to_string(self.path().join("events.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

fn envelope(id: &str, event_id: &str, event: Value) -> Value {
    json!({
        "type":"events_api", "envelope_id":id, "accepts_response_payload":false,
        "payload":{"type":"event_callback", "team_id":"TEXAMPLE", "event_id":event_id, "event":event}
    })
}

#[tokio::test]
async fn slack_acks_envelopes_but_dedupes_events_and_wakes_once_per_thread() {
    let socket_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let ws_addr = socket_listener.local_addr().unwrap();
    let state = StateDir::new();
    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}", http_listener.local_addr().unwrap());
    let mut config: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/state/receiver.json")).unwrap();
    config["paperclip_api_url"] = json!(api);
    fs::write(state.path().join("receiver.json"), config.to_string()).unwrap();

    let journal_path = state.path().join("events.jsonl");
    let app = Router::new()
        .route("/api/apps.connections.open", post(move |headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
            json!({"ok":true,"url":format!("ws://{ws_addr}/fake-ticket")}).to_string()
        }))
        .route("/api/routine-triggers/public/example-trigger/fire", post(move |headers: HeaderMap, bytes: Bytes| async move {
            assert_eq!(headers["authorization"], format!("Bearer {ROUTINE_TOKEN}"));
            assert_eq!(headers["idempotency-key"], "EvExample1");
            let value: Value = serde_json::from_slice(&bytes).unwrap();
            assert_eq!(value, json!({"action":"created","source":"slack","item_key":"slack:TEXAMPLE/CEXAMPLE/1718200000.000100"}));
            let journal = fs::read_to_string(journal_path).unwrap();
            let event: Value = serde_json::from_str(journal.lines().last().unwrap()).unwrap();
            assert_eq!(event["result"], "waking");
            (StatusCode::ACCEPTED, json!({"status":"issue_created","id":"slack-routine","linkedIssueId":"slack-issue"}).to_string())
        }));

    let http = tokio::spawn(async move { axum::serve(http_listener, app).await.unwrap() });
    let source_path = state.path().join("sources.json");
    let socket = tokio::spawn(async move {
        let (stream, _) = socket_listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        let hello = json!({"type":"hello"}).to_string();
        ws.send(Message::Text(hello.into())).await.unwrap();

        let mut message = json!({"type":"message","channel":"CEXAMPLE","user":"U123","user_team":"TEXAMPLE","ts":ROOT_TS,"text":"not for the journal"});
        let first = envelope("first", "EvExample1", message.clone());
        let retry = envelope("retry", "EvExample1", message.clone());
        message["ts"] = json!("1718200001.000200");
        message["thread_ts"] = json!(ROOT_TS);
        let reply = envelope("reply", "EvExample2", message.clone());
        message["user_team"] = json!("TOTHER");
        let external = envelope("external", "EvExample3", message.clone());
        message.as_object_mut().unwrap().remove("user_team");
        message["team"] = json!("TEXAMPLE");
        let missing_sender_team = envelope("missing-team", "EvExample4", message);

        for (frame, id) in [
            (first, "first"),
            (retry, "retry"),
            (reply, "reply"),
            (external, "external"),
            (missing_sender_team, "missing-team"),
        ] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
            let ack = ws.next().await.unwrap().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(ack.to_text().unwrap()).unwrap(),
                json!({"envelope_id":id})
            );

            let sources: Value = serde_json::from_slice(&fs::read(&source_path).unwrap()).unwrap();
            assert_eq!(sources["slack"]["state"], "listening");
            assert!(sources["slack"]["last_event_unix_secs"].is_u64());
        }

        ws.send(Message::Text(
            json!({"type":"disconnect", "reason":"refresh_requested"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    });

    let receiver = Receiver::open(state.path(), || {
        Ok(Credentials {
            slack_app_token: Some(TOKEN.into()),
            trigger_bearer: Some(ROUTINE_TOKEN.into()),
            ..Default::default()
        })
    })
    .unwrap();
    assert_eq!(state.sources()["slack"]["state"], "not_set_up");

    let result = timeout(
        Duration::from_secs(1),
        run_once(
            &receiver,
            receiver.config.slack.as_ref().unwrap(),
            TOKEN,
            &http::client().unwrap(),
            &Peer {
                open_url: &format!("{api}/api/apps.connections.open"),
                valid_socket: |url| url.scheme() == "ws" && url.host_str() == Some("127.0.0.1"),
            },
        ),
    )
    .await
    .unwrap();
    result.unwrap();

    timeout(Duration::from_secs(1), socket)
        .await
        .unwrap()
        .unwrap();

    let events = state.events();
    assert_eq!(events.len(), 6);
    assert_eq!(events[1]["result"], "run_started");
    assert_eq!(events[2]["result"], "duplicate");
    assert_eq!(events[2]["delivery_id"], "EvExample1");
    assert_eq!(events[3]["result"], "added_to_run");
    assert_eq!(events[3]["action"], "reply");
    assert_eq!(events[3]["routine_run_id"], "slack-routine");
    assert_eq!(events[4]["result"], "filtered");
    assert_eq!(events[4]["filter"], "deny");
    assert_eq!(events[5]["delivery_id"], "EvExample4");
    assert_eq!(events[5]["result"], "filtered");
    assert_eq!(events[5]["filter"], "deny");
    assert!(events[5]["error"].is_string());
    assert!(
        !events
            .iter()
            .any(|event| event.to_string().contains("not for the journal"))
    );

    let sources = state.sources();
    assert_eq!(sources["slack"]["state"], "down");
    assert_eq!(
        sources["slack"]["last_error"],
        "Socket Mode connection closed"
    );
    assert_eq!(sources["linear"]["state"], "not_set_up");
    http.abort();
}

#[tokio::test]
async fn app_token_refusal_is_not_a_connected_source() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let state = StateDir::new();
    fs::write(
        state.path().join("receiver.json"),
        include_bytes!("../../../tests/fixtures/state/receiver.json"),
    )
    .unwrap();

    let app = Router::new().route(
        "/api/apps.connections.open",
        post(|headers: HeaderMap| async move {
            assert_eq!(headers["authorization"], format!("Bearer {TOKEN}"));
            r#"{"ok":false,"error":"invalid_auth"}"#
        }),
    );
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let receiver = Receiver::open(state.path(), || {
        Ok(Credentials {
            slack_app_token: Some(TOKEN.into()),
            ..Default::default()
        })
    })
    .unwrap();

    let result = timeout(
        Duration::from_secs(1),
        run_once(
            &receiver,
            receiver.config.slack.as_ref().unwrap(),
            TOKEN,
            &http::client().unwrap(),
            &Peer {
                open_url: &format!("http://{addr}/api/apps.connections.open"),
                valid_socket: |_| panic!("no socket after refusal"),
            },
        ),
    )
    .await
    .unwrap();
    assert!(matches!(result, Err(SessionError::TokenRefused)));

    let sources = state.sources();
    assert_eq!(sources["slack"]["state"], "token_refused");
    assert!(sources["slack"]["last_event_unix_secs"].is_null());
    assert!(!sources.to_string().contains(TOKEN));
    server.abort();
}
