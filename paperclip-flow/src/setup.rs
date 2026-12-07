//! The setup panel of the Flow page: one row for each part of Flow, its read-back, and the one
//! action that sets it up ([`state/page-api.md`](../state/page-api.md), "Setup").
//!
//! The rows read Paperclip with the read key, or no key in `local_trusted`, never the board key.
//! The actions write with the board key. No row or answer holds a secret.

mod actions;
mod clone;
mod rows;
mod write;

pub use actions::{CompanyForm, LinearForm, SlackForm, Step, act};
pub use rows::read;
pub use write::{write_fields, write_receiver};

pub(crate) use clone::{clone_origin, repo_name};

use crate::{
    keychain,
    paperclip::{Client, DeploymentMode},
    read_json,
};
use serde_json::{Map, Value, json};
use std::{
    io,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::Mutex,
    time::Instant,
};

pub const TRIGGER_BEARER: &str = "swarm-flow-trigger-bearer";
pub const SLACK_TOKEN: &str = "swarm-flow-slack-app-token";
pub const LINEAR_SECRET: &str = "swarm-flow-linear-secret";
const JOB_PREFIX: &str = "io.github.priyanshuupadhyay.swarm.";
const JOBS: [&str; 3] = ["flow-receiver", "flow-watchdog", "flow-proxy"];
const RECEIVER_JOB: &str = "flow-receiver";
pub const AGENT_NAME: &str = "Flow agent";
pub const ROUTINE_TITLE: &str = "Flow wake";
/// flow-wrap's time limit for the agent that the routine row makes.
pub const TIME_LIMIT_SECS: u64 = 1800;
pub const DEFAULT_AGENT_API_URL: &str = "http://127.0.0.1:39020";

#[derive(Debug)]
pub enum SetupError {
    /// A field is invalid, or an earlier row is missing; nothing was written (400).
    Invalid(String),
    /// The action would repeat a done step (409).
    Conflict(String),
    /// A Paperclip call failed; the message names the step (502).
    Paperclip(String),
    /// `config.lock` was not free in 10 s (503).
    Busy,
    State(io::Error),
}

impl std::fmt::Display for SetupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(message) | Self::Conflict(message) | Self::Paperclip(message) => {
                f.write_str(message)
            }
            Self::Busy => f.write_str("Flow setup is busy; try again"),
            Self::State(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SetupError {}

impl From<io::Error> for SetupError {
    fn from(error: io::Error) -> Self {
        Self::State(error)
    }
}

/// The programs and places that the setup rows use. A test points them at fakes.
pub struct Env {
    /// A keychain file; `None` is the default search list.
    pub keychain: Option<PathBuf>,
    pub launchctl: PathBuf,
    pub curl: PathBuf,
    /// `expose`, which starts the Cloudflare tunnel (Decision 8 A).
    pub expose: PathBuf,
    /// The folder of the installed Flow binaries, `<swarm root>/flow-bin/bin`.
    pub flow_bin: PathBuf,
}

impl Env {
    /// The real programs, for the state folder `<swarm root>/flow`.
    pub fn for_state(state: &Path) -> Self {
        let root = state.parent().unwrap_or(state);
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_default();
        Self {
            keychain: None,
            launchctl: "/bin/launchctl".into(),
            curl: "/usr/bin/curl".into(),
            expose: home.join(".local/bin/expose"),
            flow_bin: root.join("flow-bin/bin"),
        }
    }
}

/// Results that only a check makes, kept in serve's memory: a restart of serve shows "not
/// checked" until the owner runs the check again.
#[derive(Default)]
pub struct Checks {
    edge: Mutex<Option<EdgeCheck>>,
}

#[derive(Clone)]
struct EdgeCheck {
    ok: bool,
    /// The first probe got no answer: the tunnel is down.
    no_answer: bool,
    lines: Vec<String>,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum State {
    Ok,
    NeedsAction,
    /// An outside step that only time or the owner finishes.
    Waiting,
    Down,
    Unavailable,
}

impl State {
    fn wire_name(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::NeedsAction => "needs_action",
            Self::Waiting => "waiting",
            Self::Down => "down",
            Self::Unavailable => "unavailable",
        }
    }
}

pub struct Row {
    pub id: &'static str,
    pub state: State,
    pub detail: String,
    pub since_unix_secs: Option<u64>,
    /// The `step` of `POST /api/flow/setup` and its button label; a `guide` step has no POST.
    pub action: Option<(&'static str, &'static str)>,
}

impl Row {
    fn new(id: &'static str, state: State, detail: impl Into<String>) -> Self {
        Self {
            id,
            state,
            detail: detail.into(),
            since_unix_secs: None,
            action: None,
        }
    }

    fn act(mut self, step: &'static str, label: &'static str) -> Self {
        self.action = Some((step, label));
        self
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id, "state": self.state.wire_name(), "detail": self.detail,
            "since_unix_secs": self.since_unix_secs,
            "action": self.action.map(|(step, label)| json!({"step": step, "label": label})),
        })
    }
}

fn object(path: &Path) -> io::Result<Map<String, Value>> {
    match read_json(path) {
        Ok(Value::Object(fields)) => Ok(fields),
        Ok(_) => Err(crate::invalid("not a JSON object")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Map::new()),
        Err(error) => Err(error),
    }
}

fn text<'a>(fields: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    fields.get(key)?.as_str().filter(|value| !value.is_empty())
}

/// A client for `url` in its mode: no key in `local_trusted`, else `service` from Keychain.
fn client_for(
    url: &str,
    mode: &DeploymentMode,
    service: &str,
    env: &Env,
    deadline: Instant,
) -> io::Result<Option<Client>> {
    let key = match mode {
        DeploymentMode::LocalTrusted => None,
        DeploymentMode::Authenticated => {
            match keychain::read_in(service, env.keychain.as_deref(), deadline)? {
                Some(key) => Some(key),
                None => return Ok(None),
            }
        }
    };
    Client::new(url, key.as_deref(), None).map(Some)
}

fn job_label(job: &str) -> String {
    format!("{JOB_PREFIX}{job}")
}

/// `launchctl kickstart -k` of flow-receiver, which reads its settings and secrets only at start
/// (Decision 4 A). The answer is a notice for the page.
pub(crate) fn restart_receiver(env: &Env, deadline: Instant) -> String {
    let uid = unsafe { libc::getuid() };
    let status = crate::group::output_until(
        Command::new(&env.launchctl)
            .args(["kickstart", "-k"])
            .arg(format!("gui/{uid}/{}", job_label(RECEIVER_JOB)))
            .stdin(Stdio::null())
            .stderr(Stdio::null()),
        deadline,
        64 * 1024,
    );
    match status {
        Ok((status, _)) if status.success() => "flow-receiver restarted".into(),
        _ => "Could not restart flow-receiver; it reads the change at its next start".into(),
    }
}

impl Checks {
    fn save_edge(&self, check: EdgeCheck) {
        *self.edge.lock().unwrap_or_else(|e| e.into_inner()) = Some(check);
    }
}
