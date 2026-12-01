use super::*;
use crate::receiver::Credentials;
use axum::{Router, body::Bytes, http::HeaderMap, routing::post};
use std::{fs, path::PathBuf};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;

const TOKEN: &str = "made-up-app-token";
const ROUTINE_TOKEN: &str = "made-up-slack-test-trigger";
const ROOT_TS: &str = "1718200000.000100";

struct StateDir(PathBuf);

impl Drop for StateDir {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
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
    let state = StateDir(std::env::temp_dir().join(format!(
        "flow-slack-test-{}-{}",
        std::process::id(),
        ws_addr.port()
    )));
    fs::create_dir(&state.0).unwrap();
    let http_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let api = format!("http://{}", http_listener.local_addr().unwrap());
    let mut config: Value =
        serde_json::from_str(include_str!("../../../tests/fixtures/receiver.json")).unwrap();
    config["paperclip_api_url"] = json!(api);
    fs::write(state.0.join("receiver.json"), config.to_string()).unwrap();
    let journal_path = state.0.join("events.jsonl");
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
    let socket = tokio::spawn(async move {
        let (stream, _) = socket_listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        let hello = json!({"type":"hello"}).to_string();
        ws.send(Message::Text(hello.into())).await.unwrap();
        let mut message = json!({"type":"message","channel":"CEXAMPLE","user":"U123","ts":ROOT_TS,"text":"not for the journal"});
        let first = envelope("first", "EvExample1", message.clone());
        let retry = envelope("retry", "EvExample1", message.clone());
        message["ts"] = json!("1718200001.000200");
        message["thread_ts"] = json!(ROOT_TS);
        let reply = envelope("reply", "EvExample2", message);
        for (frame, id) in [(first, "first"), (retry, "retry"), (reply, "reply")] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
            let ack = ws.next().await.unwrap().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(ack.to_text().unwrap()).unwrap(),
                json!({"envelope_id":id})
            );
        }
        ws.send(Message::Text(
            json!({"type":"disconnect", "reason":"refresh_requested"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    });
    let receiver = Receiver::open(&state.0, || {
        Ok(Credentials {
            slack_app_token: Some(TOKEN.into()),
            trigger_bearer: Some(ROUTINE_TOKEN.into()),
            ..Default::default()
        })
    })
    .unwrap();
    let result = timeout(
        Duration::from_secs(1),
        session(
            &receiver,
            receiver.config.slack.as_ref().unwrap(),
            TOKEN,
            &trigger::http_client().unwrap(),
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
    let text = fs::read_to_string(state.0.join("events.jsonl")).unwrap();
    let events: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 4);
    assert_eq!(events[1]["result"], "run_started");
    assert_eq!(events[2]["result"], "duplicate");
    assert_eq!(events[2]["delivery_id"], "EvExample1");
    assert_eq!(events[3]["result"], "added_to_run");
    assert_eq!(events[3]["action"], "reply");
    assert_eq!(events[3]["routine_run_id"], "slack-routine");
    assert!(!text.contains("not for the journal"));
    http.abort();
}
