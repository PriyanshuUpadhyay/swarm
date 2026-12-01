//! Stage-1 ingress. The binary binds one loopback listener; both sources share one writer.

mod linear;

use crate::{invalid, paperclip, read_json};
use axum::{Router, routing::post};
use serde::{Deserialize, Serialize};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::sync::{mpsc, oneshot};

#[derive(Default)]
pub struct Credentials {
    pub linear_secret: Option<String>,
    pub slack_app_token: Option<String>,
    pub trigger_bearer: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    routine_trigger_id: String,
    paperclip_api_url: String,
    linear: Option<LinearConfig>,
    slack: Option<SlackConfig>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct LinearConfig {
    organization_id: String,
    team_id: String,
    trigger_label_id: String,
    closed_state_ids: Vec<String>,
    canceled_state_ids: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SlackConfig {
    workspace_id: String,
    channel_ids: Vec<String>,
}

impl Config {
    fn load(state: &Path) -> Option<Self> {
        let config: Self =
            serde_json::from_value(read_json(&state.join("receiver.json")).ok()?).ok()?;
        let is_id = |id: &str| paperclip::path_id(id).is_ok();
        if !is_id(&config.routine_trigger_id)
            || paperclip::Client::new(&config.paperclip_api_url, None, None).is_err()
            || config.linear.as_ref().is_some_and(|linear| {
                !is_id(&linear.organization_id)
                    || !is_id(&linear.team_id)
                    || !is_id(&linear.trigger_label_id)
                    || linear
                        .closed_state_ids
                        .iter()
                        .any(|id| !is_id(id) || linear.canceled_state_ids.contains(id))
                    || linear.canceled_state_ids.iter().any(|id| !is_id(id))
            })
            || config.slack.as_ref().is_some_and(|slack| {
                !is_id(&slack.workspace_id)
                    || slack.channel_ids.is_empty()
                    || slack.channel_ids.iter().any(|id| !is_id(id))
            })
        {
            return None;
        }
        Some(config)
    }
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Source {
    Linear,
    Slack,
}

#[derive(Clone, Copy, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Action {
    Created,
    LabelAdded,
    Edited,
    Closed,
    Canceled,
    LabelRemoved,
    Reply,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Filter {
    Pass,
    Deny,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum EventResult {
    RunStarted,
    AddedToRun,
    Filtered,
    Duplicate,
    IgnoredStopped,
    BadSignature,
    Waking,
    WakeFailed,
    WakeUnknown,
}

#[derive(Deserialize, Serialize)]
struct Event {
    at_unix_secs: u64,
    source: Source,
    delivery_id: Option<String>,
    verified: bool,
    filter: Option<Filter>,
    duplicate: bool,
    item_key: Option<String>,
    sender: Option<String>,
    action: Option<Action>,
    result: EventResult,
    routine_run_id: Option<String>,
    issue_id: Option<String>,
    error: Option<&'static str>,
}

impl Event {
    fn new(source: Source, delivery_id: Option<String>, millis: u64) -> Self {
        let verified = delivery_id.is_some();
        Self {
            at_unix_secs: millis / 1000,
            source,
            delivery_id,
            verified,
            filter: verified.then_some(Filter::Deny),
            duplicate: false,
            item_key: None,
            sender: None,
            action: None,
            result: if verified {
                EventResult::Filtered
            } else {
                EventResult::BadSignature
            },
            routine_run_id: None,
            issue_id: None,
            error: None,
        }
    }
}

fn now_ms() -> u64 {
    u64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis(),
    )
    .unwrap_or(u64::MAX)
}

fn append(state: &Path, event: &Event) -> io::Result<()> {
    let path = state.join("events.jsonl");
    let missing = !path.try_exists()?;
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(path)?;
    let mut line = serde_json::to_vec(event).map_err(io::Error::other)?;
    line.push(b'\n');
    if file.write(&line)? != line.len() {
        return Err(io::ErrorKind::WriteZero.into());
    }
    file.sync_all()?;
    if missing {
        File::open(state)?.sync_all()?;
    }
    Ok(())
}

type Record = (Event, oneshot::Sender<io::Result<()>>);

#[derive(Clone)]
pub struct Receiver {
    config: Arc<Config>,
    secrets: Arc<Credentials>,
    events: mpsc::Sender<Record>,
}

impl Receiver {
    /// Call in a Tokio runtime. The deployment runs one receiver per local service.
    pub fn open(
        state: &Path,
        credentials: impl FnOnce() -> io::Result<Credentials>,
    ) -> io::Result<Self> {
        fs::create_dir_all(state)?;
        let config = Arc::new(Config::load(state).unwrap_or_default());
        let secrets = Arc::new(credentials()?);
        let (events, mut records) = mpsc::channel::<Record>(32);
        let path: PathBuf = state.into();
        tokio::task::spawn_blocking(move || {
            while let Some((event, reply)) = records.blocking_recv() {
                let _ = reply.send(append(&path, &event));
            }
        });
        Ok(Self {
            config,
            secrets,
            events,
        })
    }

    pub fn linear_router(self) -> Router {
        Router::new()
            .route("/linear", post(linear::receive))
            .with_state(self)
    }

    async fn submit(&self, event: Event) -> io::Result<()> {
        let (send, reply) = oneshot::channel();
        self.events
            .try_send((event, send))
            .map_err(|_| io::Error::other("receiver writer is unavailable or full"))?;
        reply
            .await
            .map_err(|_| invalid("receiver writer stopped"))?
    }
}
