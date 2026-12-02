//! Stage-1 ingress. The binary binds one loopback listener; both sources share one writer.

mod close;
mod health;
mod http;
mod journal;
mod linear;
mod slack;
mod trigger;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod test_support;

use crate::{
    invalid, keychain, lock, paperclip, read_json,
    runfile::{is_stopped, unix_secs},
};
use axum::{Router, routing::post};
use health::Health;
use journal::{Binding, Journal};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use std::{
    fs,
    future::Future,
    io,
    net::SocketAddr,
    path::Path,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tokio::{
    net::TcpListener,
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
    pub unreadable: CredentialErrors,
}

#[derive(Default)]
pub struct CredentialErrors {
    linear: bool,
    slack: bool,
    trigger: bool,
}

impl Credentials {
    pub fn from_keychain() -> Self {
        let read =
            |service| keychain::read(service, std::time::Instant::now() + Duration::from_secs(2));
        let linear = read("swarm-flow-linear-secret");
        let slack = read("swarm-flow-slack-app-token");
        let trigger = read("swarm-flow-trigger-bearer");
        Self {
            unreadable: CredentialErrors {
                linear: linear.is_err(),
                slack: slack.is_err(),
                trigger: trigger.is_err(),
            },
            linear_secret: linear.ok().flatten(),
            slack_app_token: slack.ok().flatten(),
            trigger_bearer: trigger.ok().flatten(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Config {
    routine_trigger_id: String,
    paperclip_api_url: String,
    #[serde(default = "default_listen")]
    listen: SocketAddr,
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

fn default_listen() -> SocketAddr {
    SocketAddr::from(([127, 0, 0, 1], 39010))
}

impl Default for Config {
    fn default() -> Self {
        Self {
            routine_trigger_id: String::new(),
            paperclip_api_url: String::new(),
            listen: default_listen(),
            linear: None,
            slack: None,
        }
    }
}

impl Config {
    fn load(state: &Path) -> io::Result<Option<Self>> {
        let value = match read_json(&state.join("receiver.json")) {
            Ok(value) => value,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };

        let config: Self =
            serde_json::from_value(value).map_err(|_| invalid("invalid receiver configuration"))?;

        let is_id = |id: &str| paperclip::path_id(id).is_ok();
        let invalid_linear = config.linear.as_ref().is_some_and(|linear| {
            !is_id(&linear.organization_id)
                || !is_id(&linear.team_id)
                || !is_id(&linear.trigger_label_id)
                || linear
                    .closed_state_ids
                    .iter()
                    .any(|id| !is_id(id) || linear.canceled_state_ids.contains(id))
                || linear.canceled_state_ids.iter().any(|id| !is_id(id))
        });
        let invalid_slack = config.slack.as_ref().is_some_and(|slack| {
            !is_id(&slack.workspace_id)
                || slack.channel_ids.is_empty()
                || slack.channel_ids.iter().any(|id| !is_id(id))
        });

        if !config.listen.ip().is_loopback()
            || config.listen.port() == 0
            || !is_id(&config.routine_trigger_id)
            || paperclip::Client::new(&config.paperclip_api_url, None, None).is_err()
            || invalid_linear
            || invalid_slack
        {
            return Err(invalid("invalid receiver configuration"));
        }

        Ok(Some(config))
    }
}

#[derive(Clone, Copy, Eq, Hash, Ord, PartialEq, PartialOrd, Deserialize, Serialize)]
#[serde(try_from = "String", into = "&'static str")]
enum Source {
    Linear,
    Slack,
}

impl Source {
    const ALL: [Self; 2] = [Self::Linear, Self::Slack];

    fn name(self) -> &'static str {
        match self {
            Self::Linear => "linear",
            Self::Slack => "slack",
        }
    }
}

impl TryFrom<String> for Source {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        Self::ALL
            .into_iter()
            .find(|source| source.name() == name)
            .ok_or("unknown event source")
    }
}

impl From<Source> for &'static str {
    fn from(source: Source) -> Self {
        source.name()
    }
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

fn linear_settings<'a>(
    config: &'a Config,
    secrets: &'a Credentials,
) -> Option<(&'a LinearConfig, &'a str)> {
    token(secrets.trigger_bearer.as_deref())?;
    let secret = secrets.linear_secret.as_deref().filter(|s| !s.is_empty())?;
    Some((config.linear.as_ref()?, secret))
}

fn slack_settings<'a>(
    config: &'a Config,
    secrets: &'a Credentials,
) -> Option<(&'a SlackConfig, &'a str)> {
    token(secrets.trigger_bearer.as_deref())?;
    Some((
        config.slack.as_ref()?,
        token(secrets.slack_app_token.as_deref())?,
    ))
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
        apply_binding(state, journal, &mut event, trigger, runtime, deadline)?;
    }

    journal.append(&event).map_err(RecordError::Journal)
}

fn apply_binding(
    state: &Path,
    journal: &mut Journal,
    event: &mut Event,
    trigger: Option<&Trigger>,
    runtime: &Handle,
    deadline: Instant,
) -> Result<(), RecordError> {
    match journal.binding(event) {
        Some(Binding::Run { routine, issue }) => {
            close::note(state, &issue, event, deadline).map_err(RecordError::Needs)?;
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
                journal.append(event).map_err(RecordError::Journal)?;

                if is_stopped(state) {
                    event.result = EventResult::IgnoredStopped;
                } else {
                    runtime.block_on(trigger.fire(event, deadline));
                }
            } else {
                event.result = EventResult::WakeFailed;
                event.error = Some("Paperclip routine credential missing".into());
            }
        }
        None => (),
    }

    Ok(())
}

enum RecordError {
    Journal(io::Error),
    Needs(io::Error),
}

type Record = (Event, Instant, oneshot::Sender<io::Result<()>>);

fn health_lock(health: &Mutex<Health>) -> io::Result<MutexGuard<'_, Health>> {
    health
        .lock()
        .map_err(|_| invalid("receiver source state unavailable"))
}

fn token(token: Option<&str>) -> Option<&str> {
    token.filter(|token| !token.is_empty() && token.bytes().all(|byte| byte.is_ascii_graphic()))
}

const BAD_SIGNATURE_INTERVAL: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Receiver {
    config: Arc<Config>,
    secrets: Arc<Credentials>,
    events: mpsc::Sender<Record>,
    health: Arc<Mutex<Health>>,
    next_bad_signature: Arc<Mutex<Option<Instant>>>,
    lease: Arc<fs::File>,
}

impl Receiver {
    /// Call in a Tokio runtime. Only one receiver can write to a state directory.
    pub fn open(
        state: &Path,
        credentials: impl FnOnce() -> io::Result<Credentials>,
    ) -> io::Result<Self> {
        fs::create_dir_all(state)?;
        let lease = Arc::new(lock::exclusive(
            &state.join("receiver.lock"),
            std::time::Instant::now() + Duration::from_millis(100),
        )?);

        let (config, setup_error) = match Config::load(state) {
            Ok(config) => (config.unwrap_or_default(), None),
            Err(_) => (
                Config::default(),
                Some("Receiver configuration is unavailable or invalid"),
            ),
        };
        let config = Arc::new(config);
        let secrets = Arc::new(credentials()?);

        let now = unix_secs();
        let mut health = Health::open(state.join("sources.json"), now)?;
        let source_error = |unreadable| {
            setup_error
                .or((unreadable || secrets.unreadable.trigger).then_some("credential unreadable"))
        };
        if linear_settings(&config, &secrets).is_none() {
            health.transition(
                Source::Linear,
                health::NOT_SET_UP,
                source_error(secrets.unreadable.linear),
                now,
            )?;
        }
        if slack_settings(&config, &secrets).is_none() {
            health.transition(
                Source::Slack,
                health::NOT_SET_UP,
                source_error(secrets.unreadable.slack),
                now,
            )?;
        } else {
            health.disconnected_on_restart(Source::Slack, now)?;
        }
        let health = Arc::new(Mutex::new(health));

        let trigger = token(secrets.trigger_bearer.as_deref())
            .filter(|_| !config.routine_trigger_id.is_empty())
            .map(|bearer| Trigger::new(&config, bearer))
            .transpose()?;
        let mut journal = Journal::open(state)?;
        let next_bad_signature = journal.next_bad_signature(now);

        let (events, mut records) = mpsc::channel::<Record>(32);
        let runtime = Handle::current();
        let state = state.to_path_buf();
        let writer_health = Arc::clone(&health);
        let writer_lease = Arc::clone(&lease);
        tokio::task::spawn_blocking(move || {
            let _lease = writer_lease;
            while let Some((event, deadline, reply)) = records.blocking_recv() {
                if Instant::now() >= deadline {
                    let _ = reply.send(Err(io::ErrorKind::TimedOut.into()));
                    continue;
                }

                if event.verified
                    && let Err(error) = health_lock(&writer_health)
                        .and_then(|mut health| health.verified(event.source, event.at_unix_secs))
                {
                    eprintln!("flow-receiver: source state unavailable; wake disabled");
                    let _ = reply.send(Err(error));
                    break;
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
            health,
            next_bad_signature: Arc::new(Mutex::new(next_bad_signature)),
            lease,
        })
    }

    pub async fn serve_linear(self, listener: TcpListener) -> io::Result<()> {
        if !listener.local_addr()?.ip().is_loopback() {
            return Err(invalid("Linear listener must use a loopback address"));
        }

        let configured = linear_settings(&self.config, &self.secrets).is_some();
        if configured {
            self.report(Source::Linear, health::LISTENING, None).await?;
        }

        let result = tokio::select! {
            result = axum::serve(listener, self.clone().linear_router()) => result,
            () = self.events.closed() => Err(invalid("receiver writer stopped")),
        };
        if configured {
            self.report(
                Source::Linear,
                health::DOWN,
                Some("Linear listener stopped"),
            )
            .await?;
        }
        result
    }

    pub async fn serve(self, shutdown: impl Future<Output = ()>) -> io::Result<()> {
        let listener = if linear_settings(&self.config, &self.secrets).is_some() {
            match TcpListener::bind(self.config.listen).await {
                Ok(listener) => Some(listener),
                Err(error) => {
                    self.report(
                        Source::Linear,
                        health::DOWN,
                        Some("Linear listener bind failed"),
                    )
                    .await?;

                    return Err(error);
                }
            }
        } else {
            None
        };

        let result = tokio::select! {
            result = async {
                let linear = async {
                    match listener {
                        Some(listener) => self.clone().serve_linear(listener).await,
                        None => {
                            self.events.closed().await;
                            Err(invalid("receiver writer stopped"))
                        }
                    }
                };
                tokio::try_join!(linear, self.serve_slack()).map(|_| ())
            } => result,
            () = shutdown => Ok(()),
        };

        let health = Arc::clone(&self.health);
        tokio::task::spawn_blocking(move || health_lock(&health)?.stop_listeners(unix_secs()))
            .await
            .map_err(|_| invalid("source state writer stopped"))??;
        result
    }

    async fn report(
        &self,
        source: Source,
        state: &'static str,
        error: Option<&'static str>,
    ) -> io::Result<()> {
        let health = Arc::clone(&self.health);
        let lease = Arc::clone(&self.lease);
        tokio::task::spawn_blocking(move || {
            let _lease = lease;
            health_lock(&health)?.transition(source, state, error, unix_secs())
        })
        .await
        .map_err(|_| invalid("source state writer stopped"))?
    }

    fn linear_router(self) -> Router {
        Router::new()
            .route("/linear", post(linear::receive))
            .with_state(self)
    }

    pub async fn serve_slack(&self) -> io::Result<()> {
        slack::serve(self).await
    }

    fn log_bad_signature(&self) -> bool {
        let Ok(mut next) = self.next_bad_signature.lock() else {
            return false;
        };
        let now = Instant::now();
        if next.is_some_and(|time| now < time) {
            return false;
        }
        *next = Some(now + BAD_SIGNATURE_INTERVAL);
        true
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
