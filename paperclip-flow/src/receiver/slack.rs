use super::{
    Action, Event, EventResult, Filter, Receiver, SlackConfig, Source, health, http, now_ms, token,
};
use crate::paperclip::path_id;
use futures_util::{SinkExt, StreamExt};
use reqwest::{Client, StatusCode, Url, header::RETRY_AFTER};
use ring::rand::{SecureRandom, SystemRandom};
use serde_json::{Value, json};
use std::{io, time::Duration};
use tokio::{
    net::TcpStream,
    time::{Instant, sleep_until, timeout, timeout_at},
};
use tokio_tungstenite::{
    MaybeTlsStream, WebSocketStream, connect_async_with_config,
    tungstenite::{Message, protocol::WebSocketConfig},
};

#[cfg(test)]
mod tests;

const OPEN_URL: &str = "https://slack.com/api/apps.connections.open";
const CONNECT_LIMIT: Duration = Duration::from_secs(10);
const IDLE_LIMIT: Duration = Duration::from_secs(120);
const BASE_BACKOFF_MS: u64 = 1_000;
const MAX_BACKOFF_MS: u64 = 60_000;
const STABLE_SESSION: Duration = Duration::from_secs(30);
const MAX_UNSTABLE_SESSIONS: usize = 6;
const SEND_LIMIT: Duration = Duration::from_secs(3);
const ACK_LIMIT: Duration = Duration::from_millis(2750);
const MAX_MESSAGE: usize = 1024 * 1024;

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

struct Peer<'a> {
    open_url: &'a str,
    valid_socket: fn(&Url) -> bool,
}

#[derive(Debug)]
enum SessionError {
    TokenRefused,
    Connection,
    RateLimited(Duration),
    Record,
    State(io::Error),
}

pub(super) async fn serve(receiver: &Receiver) -> io::Result<()> {
    serve_peer(
        receiver,
        &Peer {
            open_url: OPEN_URL,
            valid_socket: slack_socket,
        },
    )
    .await
}

async fn serve_peer(receiver: &Receiver, peer: &Peer<'_>) -> io::Result<()> {
    let (Some(config), Some(token)) = (
        receiver.config.slack.as_ref(),
        token(receiver.secrets.slack_app_token.as_deref()),
    ) else {
        return Ok(());
    };
    let client = http::client()?;
    let mut backoff = BASE_BACKOFF_MS;
    let mut unstable_sessions = 0;

    loop {
        let started = Instant::now();
        let result = run_once(receiver, config, token, &client, peer).await;
        let retry_after = match result {
            Err(SessionError::TokenRefused) => return Ok(()),
            Err(SessionError::State(error)) => return Err(error),
            Err(SessionError::RateLimited(delay)) => delay,
            Ok(()) | Err(SessionError::Connection | SessionError::Record) => Duration::ZERO,
        };

        if result.is_ok() && started.elapsed() >= STABLE_SESSION {
            unstable_sessions = 0;
            backoff = BASE_BACKOFF_MS;
        } else {
            unstable_sessions += 1;
            if unstable_sessions >= MAX_UNSTABLE_SESSIONS {
                return Err(io::Error::other("Slack reconnection attempts exhausted"));
            }
        }

        let delay = reconnect_delay(backoff).max(retry_after);
        let retry_at = Instant::now()
            .checked_add(delay)
            .ok_or_else(|| io::Error::other("Slack retry time is out of range"))?;
        sleep_until(retry_at).await;
        backoff = (backoff * 2).min(MAX_BACKOFF_MS);
    }
}

fn slack_socket(url: &Url) -> bool {
    url.scheme() == "wss"
        && url
            .host_str()
            .is_some_and(|host| host.ends_with(".slack.com"))
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
}

fn reconnect_delay(max_ms: u64) -> Duration {
    let mut bytes = [0; 2];
    let _ = SystemRandom::new().fill(&mut bytes);
    Duration::from_millis(max_ms / 2 + u64::from(u16::from_ne_bytes(bytes)) % (max_ms / 2))
}

async fn run_once(
    receiver: &Receiver,
    config: &SlackConfig,
    token: &str,
    client: &Client,
    peer: &Peer<'_>,
) -> Result<(), SessionError> {
    let result = session(receiver, config, token, client, peer).await;

    let (state, error) = match &result {
        Err(SessionError::State(_)) => return result,
        Err(SessionError::TokenRefused) => (health::TOKEN_REFUSED, "Slack refused the app token"),
        Err(SessionError::Record) => (health::DOWN, "Slack event could not be recorded"),
        Err(SessionError::Connection) => (health::DOWN, "Socket Mode connection failed"),
        Err(SessionError::RateLimited(_)) => (health::DOWN, "Slack limited connection requests"),
        Ok(()) => (health::DOWN, "Socket Mode connection closed"),
    };
    receiver
        .report(Source::Slack, state, Some(error))
        .await
        .map_err(SessionError::State)?;
    result
}

async fn session(
    receiver: &Receiver,
    config: &SlackConfig,
    token: &str,
    client: &Client,
    peer: &Peer<'_>,
) -> Result<(), SessionError> {
    let mut socket = timeout(CONNECT_LIMIT, connect(client, token, peer))
        .await
        .map_err(|_| SessionError::Connection)??;

    let hello = timeout(CONNECT_LIMIT, next_json(&mut socket))
        .await
        .map_err(|_| SessionError::Connection)??;
    if hello.is_none_or(|value| value["type"].as_str() != Some("hello")) {
        return Err(SessionError::Connection);
    }
    receiver
        .report(Source::Slack, health::LISTENING, None)
        .await
        .map_err(SessionError::State)?;

    while let Some(value) = next_json(&mut socket).await? {
        if value["type"].as_str() == Some("disconnect") {
            if value["reason"].as_str() == Some("warning") {
                continue;
            }

            break;
        }

        let Some(id) = value["envelope_id"]
            .as_str()
            .and_then(|id| path_id(id).ok())
        else {
            continue;
        };
        let deadline = Instant::now() + ACK_LIMIT;

        if value["type"].as_str() == Some("events_api") {
            let now = now_ms();
            let event = normalize(config, &value["payload"], now).unwrap_or_else(|| {
                // A retry cannot fix a missing event ID. ACK after recording the rejection.
                let mut dropped = Event::new(Source::Slack, None, now);
                dropped.result = EventResult::Filtered;
                dropped.error = Some("Socket Mode event has no valid delivery ID".into());
                dropped
            });

            match timeout_at(deadline, receiver.submit(event, deadline)).await {
                Ok(Ok(())) => (),
                _ => return Err(SessionError::Record),
            }
        }

        let ack = json!({"envelope_id": id}).to_string();
        timeout_at(deadline, socket.send(Message::Text(ack.into())))
            .await
            .map_err(|_| SessionError::Connection)?
            .map_err(|_| SessionError::Connection)?;
    }
    Ok(())
}

async fn connect(client: &Client, token: &str, peer: &Peer<'_>) -> Result<Socket, SessionError> {
    let mut opened = client
        .post(peer.open_url)
        .bearer_auth(token)
        .send()
        .await
        .map_err(|_| SessionError::Connection)?;

    match opened.status() {
        StatusCode::TOO_MANY_REQUESTS => {
            let seconds = opened
                .headers()
                .get(RETRY_AFTER)
                .and_then(|header| header.to_str().ok())
                .and_then(|seconds| seconds.parse().ok())
                .ok_or(SessionError::Connection)?;
            return Err(SessionError::RateLimited(Duration::from_secs(seconds)));
        }
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN => return Err(SessionError::TokenRefused),
        StatusCode::OK => (),
        _ => return Err(SessionError::Connection),
    }

    let body = http::response_json(&mut opened)
        .await
        .map_err(|_| SessionError::Connection)?;
    if body["ok"].as_bool() != Some(true) {
        return Err(match body["error"].as_str() {
            Some(
                "invalid_auth"
                | "not_authed"
                | "token_revoked"
                | "token_expired"
                | "account_inactive"
                | "missing_scope"
                | "not_allowed_token_type",
            ) => SessionError::TokenRefused,
            _ => SessionError::Connection,
        });
    }

    let address = body["url"]
        .as_str()
        .and_then(|value| Url::parse(value).ok())
        .filter(peer.valid_socket)
        .ok_or(SessionError::Connection)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_MESSAGE))
        .max_frame_size(Some(MAX_MESSAGE));
    let (socket, _) = connect_async_with_config(address.as_str(), Some(config), false)
        .await
        .map_err(|_| SessionError::Connection)?;
    Ok(socket)
}

async fn next_json(socket: &mut Socket) -> Result<Option<Value>, SessionError> {
    while let Some(message) = timeout(IDLE_LIMIT, socket.next())
        .await
        .map_err(|_| SessionError::Connection)?
    {
        let message = message.map_err(|_| SessionError::Connection)?;
        match message {
            Message::Text(text) => {
                let value = serde_json::from_str(&text).map_err(|_| SessionError::Connection)?;
                return Ok(Some(value));
            }

            Message::Ping(_) | Message::Close(_) => {
                let terminal = matches!(message, Message::Close(_));
                timeout(SEND_LIMIT, socket.flush())
                    .await
                    .map_err(|_| SessionError::Connection)?
                    .map_err(|_| SessionError::Connection)?;
                if terminal {
                    return Ok(None);
                }
            }
            _ => (),
        }
    }

    Ok(None)
}

fn normalize(config: &SlackConfig, payload: &Value, now: u64) -> Option<Event> {
    let delivery = path_id(payload["event_id"].as_str()?).ok()?;
    let mut event = Event::new(Source::Slack, Some(delivery.to_owned()), now);

    let message = &payload["event"];
    if payload["type"].as_str() != Some("event_callback")
        || message["type"].as_str() != Some("message")
    {
        return Some(event);
    }
    let (message, edited) = match message["subtype"].as_str() {
        None => (message, false),
        Some("message_changed") => (&message["message"], true),
        Some(_) => return Some(event),
    };

    let Some(user) = message["user"].as_str() else {
        return Some(event);
    };
    if !message["bot_id"].is_null()
        || !message["app_id"].is_null()
        || payload["authorizations"].as_array().is_some_and(|auths| {
            auths.iter().any(|auth| {
                auth["is_bot"].as_bool() == Some(true) && auth["user_id"].as_str() == Some(user)
            })
        })
    {
        return Some(event);
    }

    let Some(workspace) = payload["team_id"].as_str().and_then(|id| path_id(id).ok()) else {
        return Some(event);
    };
    let channel = message["channel"]
        .as_str()
        .or_else(|| payload["event"]["channel"].as_str());
    let Some(channel) = channel.and_then(|id| path_id(id).ok()) else {
        return Some(event);
    };

    let Some(ts) = message["ts"].as_str().filter(|ts| valid_ts(ts)) else {
        return Some(event);
    };
    let root = match &message["thread_ts"] {
        Value::Null => ts,
        Value::String(root) if valid_ts(root) => root,
        _ => return Some(event),
    };

    event.item_key = Some(format!("slack:{workspace}/{channel}/{root}"));
    event.action = Some(if edited {
        Action::Edited
    } else if root == ts {
        Action::Created
    } else {
        Action::Reply
    });

    let sender_team = message.get("user_team").or_else(|| message.get("team"));
    event.in_scope = workspace == config.workspace_id
        && sender_team.and_then(Value::as_str) == Some(&config.workspace_id)
        && config.channel_ids.iter().any(|id| id == channel);
    if event.in_scope {
        event.filter = Some(Filter::Pass);
    }
    Some(event)
}

fn valid_ts(ts: &str) -> bool {
    ts.len() <= 32
        && ts.split_once('.').is_some_and(|(seconds, fraction)| {
            !seconds.is_empty()
                && !fraction.is_empty()
                && seconds
                    .bytes()
                    .chain(fraction.bytes())
                    .all(|byte| byte.is_ascii_digit())
        })
}
