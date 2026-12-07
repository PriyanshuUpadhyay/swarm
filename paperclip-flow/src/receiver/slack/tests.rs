use super::*;
use crate::receiver::{Credentials, test_support::TempDir};
use axum::{Router, routing::post};
use std::{fs, path::Path};
use tokio::net::TcpListener;
use tokio_tungstenite::accept_async;

mod invalid;
mod reconnect;

const TOKEN: &str = "made-up-app-token";
const ROOT_TS: &str = "1718200000.000100";

struct StateDir(TempDir);

impl StateDir {
    fn new() -> Self {
        Self(TempDir::new())
    }

    fn path(&self) -> &Path {
        self.0.path()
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
