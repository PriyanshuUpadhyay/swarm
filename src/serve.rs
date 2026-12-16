//! HTTP server state and route modules.

use axum::{
    Json, Router,
    body::Body as HttpBody,
    extract::{DefaultBodyLimit, FromRequest, Query, Request, State, rejection::JsonRejection},
    http::{HeaderValue, Method, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response, Sse, sse::Event},
    routing::{MethodRouter, get, post},
};
use rusqlite::OptionalExtension;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashMap, HashSet, VecDeque},
    convert::Infallible,
    io::{Read, Write},
    path::{Component, Path, PathBuf},
    pin::Pin,
    sync::{
        Arc, Condvar, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
    time::Duration,
};
#[cfg(test)]
use swarm::view::transcript::Record;
use swarm::view::transcript::{
    self as view, Row,
    reader_rows::{ROW_RECORD_LIMIT, ReaderRows},
};
use swarm::view::{
    changes, choices, choices_store, claude_text, discovery, fields, handoff, lifecycle,
    navigation, queue, tabs, tree, workspace_panel,
};
use tokio::sync::{mpsc, oneshot, watch};
use tokio_stream::Stream;

const QUEUE_LIMIT: usize = 1024;
/// How many ended chat starts keep their `done` frame for a page whose stream was down.
const STARTS_KEPT: usize = 64;
type App = Arc<Server>;

#[derive(Clone, Debug)]
struct ApiError {
    status: StatusCode,
    body: Json<Value>,
}

impl ApiError {
    fn with_status(mut self, status: StatusCode) -> Self {
        self.status = status;
        self
    }

    fn text(&self) -> &str {
        self.body.0["error"].as_str().unwrap_or_default()
    }

    fn send_unconfirmed(&self) -> bool {
        self.body.0["sendUnconfirmed"] == true
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, self.body).into_response()
    }
}

fn error(status: StatusCode, message: &str) -> ApiError {
    ApiError {
        status,
        body: Json(json!({"error": message})),
    }
}

macro_rules! internal_error {
    ($($ty:ty),+ $(,)?) => {$(
        impl From<$ty> for ApiError {
            fn from(err: $ty) -> Self {
                error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())
            }
        }
    )+};
}
internal_error!(rusqlite::Error, std::io::Error, Box<dyn std::error::Error>);

impl From<tokio::task::JoinError> for ApiError {
    fn from(_: tokio::task::JoinError) -> Self {
        error(StatusCode::INTERNAL_SERVER_ERROR, "server task failed")
    }
}

async fn blocking<T: Send + 'static>(
    run: impl FnOnce() -> T + Send + 'static,
) -> Result<T, ApiError> {
    Ok(tokio::task::spawn_blocking(run).await?)
}

struct Body<T>(T);

impl<T: serde::de::DeserializeOwned, S: Send + Sync> FromRequest<S> for Body<T> {
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        Json::<T>::from_request(request, state)
            .await
            .map(|Json(body)| Self(body))
            .map_err(|err| {
                let status = match err.status() {
                    StatusCode::PAYLOAD_TOO_LARGE => StatusCode::PAYLOAD_TOO_LARGE,
                    _ => StatusCode::BAD_REQUEST,
                };
                error(status, &err.body_text())
            })
    }
}

fn error_with_retry_after(status: StatusCode, message: &str, retry_after: Duration) -> Response {
    let mut response = error(status, message).into_response();
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, retry_after.as_secs().into());
    response
}

struct Server {
    root: PathBuf,
    port: u16,
    /// A `swarm ui` server, which writes its record; only it can restart on a new build.
    ui: bool,
    token: String,
    assets: Option<PathBuf>,
    dev_origin: Option<String>,
    hub: Mutex<Hub>,
    directories: Mutex<HashMap<String, (Option<String>, String)>>,
    /// Chair logs that snapshots found by their chair's id, for the tree refresh to store.
    found_chair_logs: Mutex<snapshot::FoundChairLogs>,
    stopped: AtomicBool,
    cli: PathBuf,
    actions: mpsc::Sender<ActionJob>,
    tree_cache: Mutex<TreeCache>,
    handoffs: Mutex<HashMap<String, HandoffRun>>,
    chat_create: tokio::sync::Mutex<()>,
    /// One lock for each project, held while a chat start picks its worktree name and makes it,
    /// so two starts with one prompt get two names (ADR 0149).
    worktree_locks: Mutex<HashMap<String, Arc<ProjectStarts>>>,
    // shortcut: the cooldown resets on server restart; seed from cache if restart bursts matter.
    usage_refresh:
        Mutex<HashMap<swarm::providers::Provider, (tokio::time::Instant, Option<ApiError>)>>,
    commands: Mutex<HashMap<(String, String), Arc<CommandsSlot>>>,
    /// Wakes the 1 s agent-listing coordinator immediately after an owner action (e.g. Answer).
    coordinator_wake: Arc<(Mutex<bool>, Condvar)>,
}

impl Server {
    pub(crate) fn wake_coordinator(&self) {
        let (lock, cvar) = &*self.coordinator_wake;
        let mut pending = lock.lock().unwrap_or_else(|e| e.into_inner());
        *pending = true;
        cvar.notify_all();
    }

    pub(crate) fn wake_signal(&self) -> Arc<(Mutex<bool>, Condvar)> {
        Arc::clone(&self.coordinator_wake)
    }
}

pub(crate) fn wait_for_wake(signal: &(Mutex<bool>, Condvar), timeout: Duration) {
    if timeout.is_zero() {
        return;
    }
    let (lock, cvar) = signal;
    let mut woken = lock.lock().unwrap_or_else(|e| e.into_inner());
    if !*woken {
        let (guard, _) = cvar
            .wait_timeout(woken, timeout)
            .unwrap_or_else(|e| e.into_inner());
        woken = guard;
    }
    *woken = false;
}

/// One agent's `/` menu list: the last answer and when it goes stale, and the lock its one
/// running probe holds.
#[derive(Default)]
struct CommandsSlot {
    last: Mutex<Option<(tokio::time::Instant, Value)>>,
    probe: tokio::sync::Mutex<()>,
}

#[derive(Default)]
struct TreeCache {
    discovery: discovery::Discovery,
    fields: BTreeMap<String, (Option<tree::Checkout>, fields::WorkspaceFields)>,
    snapshot: Value,
    revision: String,
    saved: Option<choices_store::Saved>,
}

struct Hub {
    version: u64,
    agents: Value,
    streams: HashMap<String, Client>,
    followers: HashMap<String, Follower>,
    retiring: HashMap<String, watch::Receiver<bool>>,
    // In-flight transcript reads must not reinstall a retired worker after a reset.
    transcript_reads: HashMap<String, Arc<()>>,
    row_cache: VecDeque<(String, ReaderRows)>,
    /// The `done` frames of the last chat starts, for a page whose stream was down (ADR 0149).
    starts_done: VecDeque<(String, Value)>,
    /// The ids of chat starts that have not sent their `done` frame yet.
    starts_running: HashSet<String>,
}

struct Client {
    queue: VecDeque<Frame>,
    waker: Option<Waker>,
    keys: HashMap<String, u64>,
}

#[derive(Clone)]
struct Frame {
    name: &'static str,
    data: String,
    key: Option<String>,
}

impl Frame {
    fn new(name: &'static str, data: Value, key: Option<&str>) -> Self {
        Self {
            name,
            data: data.to_string(),
            key: key.map(str::to_owned),
        }
    }
}

impl Client {
    fn push(&mut self, mut frame: Frame) {
        if frame.name == "snapshot" {
            self.queue.retain(|queued| queued.name != "snapshot");
        }
        // Only a key's newest live text matters, so a stalled page holds one per key.
        if frame.name == "live" {
            self.queue
                .retain(|queued| queued.name != "live" || queued.key != frame.key);
        }
        if self.queue.len() == QUEUE_LIMIT {
            let keys: HashSet<_> = self
                .queue
                .iter()
                .filter_map(|queued| queued.key.clone())
                .collect();
            self.queue
                .retain(|queued| queued.key.is_none() && queued.name != "ping");
            for key in keys {
                self.queue
                    .push_back(Frame::new("reset", json!({"key": key}), Some(&key)));
            }
            if let Some(key) = frame.key.as_deref() {
                self.queue
                    .retain(|queued| queued.key.as_deref() != Some(key));
                frame = Frame::new("reset", json!({"key": key}), Some(key));
            }
        }
        self.queue.push_back(frame);
        if let Some(waker) = self.waker.take() {
            waker.wake();
        }
    }
}

struct Follower {
    generation: String,
    from: u64,
    stop: watch::Sender<bool>,
    done: watch::Receiver<bool>,
    rows: Option<ReaderRows>,
    rendering_rows: bool,
    rows_version: u64,
    rows_changed: watch::Sender<()>,
}

impl Hub {
    /// Hold a generation only while a page or subscription is being prepared.
    fn begin_read(&mut self, key: &str) -> Arc<()> {
        self.transcript_reads
            .retain(|_, token| Arc::strong_count(token) > 1);
        self.transcript_reads
            .entry(key.to_owned())
            .or_default()
            .clone()
    }

    fn check_read(&self, key: &str, token: &Arc<()>) -> Result<(), ApiError> {
        if self
            .transcript_reads
            .get(key)
            .is_some_and(|active| Arc::ptr_eq(active, token))
        {
            Ok(())
        } else {
            Err(error(
                StatusCode::CONFLICT,
                "Worker changed during transcript read",
            ))
        }
    }

    /// Marks a chat start running until its `done` frame (ADR 0149).
    fn begin_start(&mut self, id: String) {
        self.starts_running.insert(id);
    }

    /// Ends a chat start and keeps its `done` frame, with the last `STARTS_KEPT`, for a page
    /// whose stream was down (ADR 0149).
    fn finish_start(&mut self, id: &str, frame: Value) {
        self.starts_running.remove(id);
        if self.starts_done.len() == STARTS_KEPT {
            self.starts_done.pop_front();
        }
        self.starts_done.push_back((id.to_owned(), frame));
    }

    fn cache_rows(&mut self, key: String, rows: ReaderRows) {
        self.row_cache.retain(|(cached, _)| cached != &key);
        self.row_cache.push_back((key, rows));
        while self.row_cache.len() > 4 {
            self.row_cache.pop_front();
        }
    }
    fn bump(&mut self) {
        self.version += 1;
        let frame = Frame::new("snapshot", json!({"version": self.version}), None);
        self.publish(frame);
    }
    fn publish(&mut self, frame: Frame) {
        for stream in self.streams.values_mut() {
            stream.push(frame.clone());
        }
    }

    fn prune(&mut self) {
        self.retiring
            .retain(|_, done| !*done.borrow() && done.has_changed().is_ok());
        let unused: Vec<_> = self
            .followers
            .keys()
            .filter(|key| {
                !self
                    .streams
                    .values()
                    .any(|stream| stream.keys.contains_key(*key))
            })
            .cloned()
            .collect();
        for key in unused {
            let follower = self.followers.remove(&key).unwrap();
            let _ = follower.stop.send(true);
            if let Some(rows) = follower.rows {
                self.cache_rows(key.clone(), rows);
            }
            self.retiring.insert(key, follower.done);
        }
    }
}

mod action_execute;
use action_execute::*;

mod actions;
use actions::*;

mod assets;
use assets::*;

mod background;
use background::*;

mod browser;
use browser::*;

mod choice_routes;
use choice_routes::*;

mod cli_process;
use cli_process::*;

mod commands;
use commands::*;

mod continue_chat;
use continue_chat::*;

mod coordinator;
mod fallback;
use coordinator::*;

mod daemon;
use daemon::*;

mod events;
use events::*;

mod flow;

mod follow;
use follow::*;

mod fonts;
use fonts::*;

mod guards;
use guards::*;

mod images;
use images::*;

mod lifecycle_apply;
use lifecycle_apply::*;

mod lifecycle_routes;
use lifecycle_routes::*;

mod live_delta;
use live_delta::row_frame;

#[cfg(test)]
#[path = "serve/live_rows/tests.rs"]
mod reader_rows_tests;

mod live_turn;
use live_turn::*;

mod new_chat;
use new_chat::*;

mod owner;
use owner::*;

mod panels;
use panels::*;

mod pages;
mod pages_hub;

mod prompt_actions;
use prompt_actions::*;

mod row_pages;
use row_pages::*;

mod transcript_read;
use transcript_read::*;

mod runtime;
use runtime::*;

mod setup;
use setup::*;

mod snapshot;
use snapshot::*;

mod terminal;
use terminal::*;
mod shells;
use shells::{shells_close, shells_create, shells_list};
mod branch;
use branch::*;

mod tool_output;
use tool_output::*;

mod transcript_routes;
use transcript_routes::*;

mod tree_routes;
use tree_routes::*;

mod ui;
use ui::*;

mod update;
use update::*;

mod usage;
use usage::*;

mod workspace_setup;
use workspace_setup::*;

pub use pages::pages;
pub use runtime::run;
pub use ui::{open_chat, ui, ui_state};

#[cfg(test)]
mod test_support;
