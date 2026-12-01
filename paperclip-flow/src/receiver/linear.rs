use super::{Action, Event, Filter, LinearConfig, Receiver, Source, now_ms};
use crate::paperclip::path_id;
use axum::{
    body::to_bytes,
    extract::{Request, State},
    http::{HeaderMap, StatusCode},
};
use ring::hmac;
use serde_json::Value;
use std::time::Duration;
use tokio::time::{Instant, timeout_at};

const WEBHOOK_BUDGET: Duration = Duration::from_secs(4);
const MAX_BYTES: usize = 1024 * 1024;
const FRESHNESS_MS: u64 = 60_000;

pub(super) async fn receive(State(receiver): State<Receiver>, request: Request) -> StatusCode {
    let Some(config) = &receiver.config.linear else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    let Some(secret) = receiver
        .secrets
        .linear_secret
        .as_ref()
        .filter(|s| !s.is_empty())
    else {
        return StatusCode::SERVICE_UNAVAILABLE;
    };
    let deadline = Instant::now() + WEBHOOK_BUDGET;
    timeout_at(deadline, async {
        let (parts, body) = request.into_parts();
        let Ok(body) = to_bytes(body, MAX_BYTES).await else {
            return StatusCode::PAYLOAD_TOO_LARGE;
        };
        let now = now_ms();
        let parsed = verified(secret, &parts.headers, &body, now);
        let (event, status) = match parsed {
            Some((delivery, body)) => (normalize(config, delivery, &body, now), StatusCode::OK),
            None => (
                Event::new(Source::Linear, None, now),
                StatusCode::UNAUTHORIZED,
            ),
        };
        match receiver.submit(event, deadline).await {
            Ok(()) => status,
            Err(_) if status == StatusCode::UNAUTHORIZED => status,
            Err(_) => StatusCode::SERVICE_UNAVAILABLE,
        }
    })
    .await
    .unwrap_or(StatusCode::SERVICE_UNAVAILABLE)
}

fn verified<'a>(
    secret: &str,
    headers: &'a HeaderMap,
    body: &[u8],
    now: u64,
) -> Option<(&'a str, Value)> {
    let tag = header(headers, "linear-signature")?.as_bytes();
    if tag.len() != 64 || !tag.iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    let mut decoded = [0; 32];
    for (dst, pair) in decoded.iter_mut().zip(tag.chunks_exact(2)) {
        *dst = u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok()?;
    }
    let key = hmac::Key::new(hmac::HMAC_SHA256, secret.as_bytes());
    hmac::verify(&key, body, &decoded).ok()?;

    let delivery = header(headers, "linear-delivery")?;
    if !delivery_uuid(delivery) {
        return None;
    }
    let parsed: Value = serde_json::from_slice(body).ok()?;
    let sent = parsed["webhookTimestamp"].as_u64()?;
    (now.abs_diff(sent) <= FRESHNESS_MS).then_some((delivery, parsed))
}

fn header<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn delivery_uuid(id: &str) -> bool {
    let id = id.as_bytes();
    id.len() == 36
        && id[14] == b'4'
        && matches!(id[19], b'8' | b'9' | b'a' | b'b' | b'A' | b'B')
        && id.iter().enumerate().all(|(index, byte)| {
            if matches!(index, 8 | 13 | 18 | 23) {
                *byte == b'-'
            } else {
                byte.is_ascii_hexdigit()
            }
        })
}

fn normalize(config: &LinearConfig, delivery: &str, body: &Value, now: u64) -> Event {
    let mut event = Event::new(Source::Linear, Some(delivery.to_ascii_lowercase()), now);
    if body["type"].as_str() != Some("Issue") {
        return event;
    }
    let data = &body["data"];
    let Some(issue) = data["id"].as_str().and_then(|id| path_id(id).ok()) else {
        return event;
    };
    event.item_key = Some(format!("linear:{issue}"));
    event.sender = display_name(&body["actor"]["name"]);
    let labels = has_label(&data["labelIds"], &config.trigger_label_id);
    let previous = &body["updatedFrom"];
    let was_labeled = has_label(&previous["labelIds"], &config.trigger_label_id);
    let state = data["stateId"].as_str();
    event.action = match body["action"].as_str() {
        Some("create") => Some(Action::Created),
        Some("remove") => Some(Action::Closed),
        Some("update") => Some(match state {
            Some(id)
                if previous.get("stateId").is_some()
                    && config.canceled_state_ids.iter().any(|state| state == id) =>
            {
                Action::Canceled
            }
            Some(id)
                if previous.get("stateId").is_some()
                    && config.closed_state_ids.iter().any(|state| state == id) =>
            {
                Action::Closed
            }
            _ if labels == Some(true) && was_labeled == Some(false) => Action::LabelAdded,
            _ if labels == Some(false) && was_labeled == Some(true) => Action::LabelRemoved,
            _ => Action::Edited,
        }),
        _ => None,
    };
    event.in_scope = event.action.is_some()
        && body["organizationId"].as_str() == Some(&config.organization_id)
        && data["teamId"].as_str() == Some(&config.team_id);
    if event.in_scope && labels == Some(true) {
        event.filter = Some(Filter::Pass);
    }
    event
}

fn has_label(value: &Value, label: &str) -> Option<bool> {
    let values = value.as_array()?;
    values
        .iter()
        .all(Value::is_string)
        .then(|| values.iter().any(|value| value.as_str() == Some(label)))
}

fn display_name(value: &Value) -> Option<String> {
    let name = value.as_str()?.trim();
    if name.is_empty() || name.chars().any(char::is_control) {
        return None;
    }
    Some(name.chars().take(120).collect())
}
