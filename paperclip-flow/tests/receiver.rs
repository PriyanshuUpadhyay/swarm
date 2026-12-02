#![cfg(feature = "receiver")]

use paperclip_flow::receiver::{Credentials, Receiver};
use ring::hmac;
use serde_json::{Value, json};
use std::{
    fs,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{net::TcpListener, task::JoinHandle};

#[path = "receiver/close.rs"]
mod close;
#[path = "receiver/health.rs"]
mod health;
#[path = "receiver/service.rs"]
mod service;
#[path = "receiver/stop.rs"]
mod stop;
#[path = "receiver/wake.rs"]
mod wake;

const SECRET: &str = "made-up-linear-secret";
const DELIVERY: &str = "451ed945-4515-48c0-8a00-19e1fee79211";
const OTHER_DELIVERY: &str = "54042145-0436-4527-8a28-7965dd4475b1";

struct State(PathBuf);

impl State {
    fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "flow-receiver-test-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        fs::write(
            path.join("receiver.json"),
            include_bytes!("fixtures/state/receiver.json"),
        )
        .unwrap();
        Self(path)
    }

    fn events(&self) -> Vec<Value> {
        fs::read_to_string(self.0.join("events.jsonl"))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }
}

impl Drop for State {
    fn drop(&mut self) {
        fs::remove_dir_all(&self.0).unwrap();
    }
}

async fn receiver(state: &State) -> (String, JoinHandle<()>) {
    receiver_with_bearer(state, None).await
}

async fn receiver_with_bearer(state: &State, bearer: Option<&str>) -> (String, JoinHandle<()>) {
    let receiver = Receiver::open(&state.0, || {
        Ok(Credentials {
            linear_secret: Some(SECRET.into()),
            trigger_bearer: bearer.map(str::to_owned),
            ..Default::default()
        })
    })
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/linear", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        receiver.serve_linear(listener).await.unwrap();
    });
    (url, server)
}

fn issue(team: &str) -> Value {
    json!({
        "type": "Issue",
        "organizationId": "example-org",
        "action": "create",
        "actor": {"name": "Test sender"},
        "data": {"id": "example-issue", "teamId": team, "labelIds": ["example-label"], "description": "never persist this"},
        "webhookTimestamp": SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_millis(),
    })
}

async fn deliver(url: &str, id: &str, body: &Value, secret: &str) -> reqwest::StatusCode {
    let body = body.to_string();
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    let signature: String = hmac::sign(&key, body.as_bytes())
        .as_ref()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(1))
        .build()
        .unwrap()
        .post(url)
        .header("Linear-Delivery", id)
        .header("Linear-Signature", signature)
        .body(body)
        .send()
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn linear_authenticates_raw_payload_and_enforces_the_pilot_filter() {
    let state = State::new();
    let (url, server) = receiver(&state).await;
    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), SECRET).await,
        200
    );
    assert_eq!(
        deliver(&url, OTHER_DELIVERY, &issue("other-team"), SECRET).await,
        200
    );
    let events = state.events();
    assert_eq!(events[0]["verified"], true);
    assert_eq!(events[0]["filter"], "pass");
    assert_eq!(events[0]["item_key"], "linear:example-issue");
    assert_eq!(events[0]["sender"], "Test sender");
    assert_eq!(events[1]["filter"], "deny");
    assert_eq!(events[1]["result"], "filtered");
    assert!(!format!("{events:?}").contains("never persist this"));
    server.abort();
}

#[tokio::test]
async fn wrong_linear_signature_records_no_request_fields() {
    let state = State::new();
    let (url, server) = receiver(&state).await;
    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), "wrong").await,
        401
    );
    assert_eq!(
        deliver(&url, OTHER_DELIVERY, &issue("example-team"), "wrong").await,
        401
    );

    let events = state.events();
    assert_eq!(events.len(), 1);
    let event = &events[0];
    assert_eq!(event["result"], "bad_signature");
    assert_eq!(event["verified"], false);
    for field in ["delivery_id", "filter", "sender", "item_key", "action"] {
        assert!(event[field].is_null(), "{field} was stored");
    }
    server.abort();
}
