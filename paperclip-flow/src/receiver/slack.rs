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
    time::{Instant, sleep, timeout, timeout_at},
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
const MAX_BACKOFF_MS: u64 = 5 * 60 * 1_000;
const STABLE_SESSION: Duration = Duration::from_secs(30);
const MAX_RETRY_AFTER_SECS: u64 = 15 * 60;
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
    Client,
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
        http::client,
    )
    .await
}

async fn serve_peer(
    receiver: &Receiver,
    peer: &Peer<'_>,
    mut make_client: impl FnMut() -> io::Result<Client>,
) -> io::Result<()> {
    let (Some(config), Some(token)) = (
        receiver.config.slack.as_ref(),
        token(receiver.secrets.slack_app_token.as_deref()),
    ) else {
        return Ok(());
    };
    let mut client = None;
    let mut backoff = BASE_BACKOFF_MS;

    loop {
        let started = Instant::now();
        if client.is_none() {
            client = make_client().ok();
        }

        let result = match &client {
            Some(client) => run_once(receiver, config, token, client, peer).await,
            None => report_session(receiver, Err(SessionError::Client)).await,
        };

        let retry_after = match result {
            Err(SessionError::RateLimited(delay)) => delay,
            Err(SessionError::State(error)) => {
                eprintln!(
                    "flow-receiver: could not report Slack state ({})",
                    error.kind()
                );
                Duration::ZERO
            }

            Ok(())
            | Err(
                SessionError::TokenRefused
                | SessionError::Client
                | SessionError::Connection
                | SessionError::Record,
            ) => Duration::ZERO,
        };

        if started.elapsed() >= STABLE_SESSION {
            backoff = BASE_BACKOFF_MS;
        }

        let delay = reconnect_delay(backoff).max(retry_after);
        sleep(delay).await;
        backoff = next_backoff(backoff);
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

fn next_backoff(backoff: u64) -> u64 {
    (backoff * 2).min(MAX_BACKOFF_MS)
}

fn reconnect_delay(max_ms: u64) -> Duration {
    let mut bytes = [0; 4];
    let _ = SystemRandom::new().fill(&mut bytes);
    let half = max_ms / 2;
    Duration::from_millis(half + u64::from(u32::from_ne_bytes(bytes)) % half)
}

async fn run_once(
    receiver: &Receiver,
    config: &SlackConfig,
    token: &str,
    client: &Client,
    peer: &Peer<'_>,
) -> Result<(), SessionError> {
    let result = session(receiver, config, token, client, peer).await;
    report_session(receiver, result).await
}

async fn report_session(
    receiver: &Receiver,
    result: Result<(), SessionError>,
) -> Result<(), SessionError> {
    let (state, error) = match &result {
        Err(SessionError::State(_)) => return result,
        Err(SessionError::TokenRefused) => (health::TOKEN_REFUSED, "Slack refused the app token"),
        Err(SessionError::Client) => (health::DOWN, "Slack HTTP client could not start"),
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
                .filter(|seconds| {
                    !seconds.is_empty() && seconds.bytes().all(|byte| byte.is_ascii_digit())
                })
                .ok_or(SessionError::Connection)?;

            let seconds = seconds.parse::<u64>().unwrap_or(u64::MAX);
            return Err(SessionError::RateLimited(Duration::from_secs(
                seconds.min(MAX_RETRY_AFTER_SECS),
            )));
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

    let Some(sender_team) = message["user_team"].as_str() else {
        event.error = Some("Slack message has no sender workspace".into());
        return Some(event);
    };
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

    event.in_scope = workspace == config.workspace_id
        && sender_team == config.workspace_id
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
