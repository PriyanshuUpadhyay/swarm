//! Stage-1 ingress. The binary binds one loopback listener; both sources share one writer.

mod close;
mod journal;
mod linear;
mod slack;
mod trigger;

use crate::{invalid, paperclip, read_json};
use axum::{Router, routing::post};
use journal::{Binding, Journal};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    fs, io,
    path::Path,
    sync::Arc,
    time::{SystemTime, UNIX_EPOCH},
};
use tokio::{
    runtime::Handle,
    sync::{mpsc, oneshot},
    time::Instant,
};
use trigger::Trigger;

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

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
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

#[derive(PartialEq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Filter {
    Pass,
    Deny,
}

#[derive(PartialEq, Deserialize, Serialize)]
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
    error: Option<String>,
    #[serde(skip)]
    in_scope: bool,
    #[serde(flatten)]
    extra: Map<String, Value>,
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
            in_scope: false,
            extra: Map::new(),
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

fn is_stopped(state: &Path) -> bool {
    !matches!(fs::symlink_metadata(state.join("stopped.json")), Err(error) if error.kind() == io::ErrorKind::NotFound)
}

fn process_record(
    state: &Path,
    journal: &mut Journal,
    mut event: Event,
    trigger: Option<&Trigger>,
    runtime: &Handle,
    deadline: Instant,
) -> Result<(), RecordError> {
    if journal.has_delivery(&event) {
        event.duplicate = true;
        event.result = EventResult::Duplicate;
    } else if event.verified && is_stopped(state) {
        event.filter = None;
        event.result = EventResult::IgnoredStopped;
    } else if event.in_scope {
        match journal.binding(&event) {
            Some(Binding::Run { routine, issue }) => {
                close::note(state, &issue, &event, deadline).map_err(RecordError::Needs)?;
                event.filter = Some(Filter::Pass);
                event.result = EventResult::AddedToRun;
                event.routine_run_id = Some(routine);
                event.issue_id = Some(issue);
            }
            Some(Binding::Uncertain(_)) => {
                event.filter = Some(Filter::Pass);
                event.result = EventResult::WakeUnknown;
                event.error = Some("previous wake outcome is unknown for this item".into());
            }
            None if event.filter == Some(Filter::Pass)
                && matches!(event.action, Some(Action::Created | Action::LabelAdded)) =>
            {
                if let Some(trigger) = trigger {
                    event.result = EventResult::Waking;
                    journal.append(&event).map_err(RecordError::Journal)?;
                    if is_stopped(state) {
                        event.result = EventResult::IgnoredStopped;
                    } else if Instant::now() >= deadline {
                        event.result = EventResult::WakeFailed;
                        event.error = Some("delivery deadline elapsed before wake".into());
                    } else {
                        runtime.block_on(trigger.fire(&mut event, deadline));
                    }
                } else {
                    event.result = EventResult::WakeFailed;
                    event.error = Some("Paperclip routine credential missing".into());
                }
            }
            None => (),
        }
    }
    journal.append(&event).map_err(RecordError::Journal)
}

enum RecordError {
    Journal(io::Error),
    Needs(io::Error),
}

type Record = (Event, Instant, oneshot::Sender<io::Result<()>>);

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
        let trigger = secrets
            .trigger_bearer
            .as_deref()
            .filter(|secret| {
                !config.routine_trigger_id.is_empty()
                    && !secret.is_empty()
                    && secret.bytes().all(|byte| byte.is_ascii_graphic())
            })
            .map(|bearer| Trigger::new(&config, bearer))
            .transpose()?;
        let mut journal = Journal::open(state)?;
        let (events, mut records) = mpsc::channel::<Record>(32);
        let runtime = Handle::current();
        let state = state.to_path_buf();
        tokio::task::spawn_blocking(move || {
            while let Some((event, deadline, reply)) = records.blocking_recv() {
                if Instant::now() >= deadline {
                    let _ = reply.send(Err(io::ErrorKind::TimedOut.into()));
                    continue;
                }
                let result = process_record(
                    &state,
                    &mut journal,
                    event,
                    trigger.as_ref(),
                    &runtime,
                    deadline,
                );
                let result = match result {
                    Ok(()) => Ok(()),
                    Err(RecordError::Needs(error)) => {
                        eprintln!(
                            "flow-receiver: could not record source closure ({})",
                            error.kind()
                        );
                        Err(error)
                    }
                    Err(RecordError::Journal(error)) => {
                        eprintln!("flow-receiver: event journal unavailable; wake disabled");
                        let _ = reply.send(Err(error));
                        break;
                    }
                };
                let _ = reply.send(result);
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

    pub async fn serve_slack(&self) -> io::Result<()> {
        slack::serve(self).await
    }

    async fn submit(&self, event: Event, deadline: Instant) -> io::Result<()> {
        let (send, reply) = oneshot::channel();
        self.events
            .try_send((event, deadline, send))
            .map_err(|_| io::Error::other("receiver writer is unavailable or full"))?;
        reply
            .await
            .map_err(|_| invalid("receiver writer stopped"))?
    }
}
