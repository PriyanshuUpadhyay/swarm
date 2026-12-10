use crate::agent_state::{AgentState, Source, WaitKind};
use crate::managed::{
    Conflict, ConflictKind, Edit, FilePlan, Kind, Writer, json_object, json_text, read_json_object,
    read_optional, read_text, refuse_read_only, retried,
};
use crate::message::{Delivery, Kind as MessageKind, TalkMode};
use crate::providers::{Provider, StoredProvider};

use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Agent {
    pub id: String,
    pub role: String,
    pub pane: Option<String>,
    pub provider: Option<StoredProvider>,
    pub created_at: i64,
    pub alive: Option<bool>,
    /// `working`, `blocked`, `done`, or `error`, the Program Status Protocol names; null until the first report (ADR 0021).
    pub state: Option<AgentState>,
    pub state_at_s: Option<i64>,
    /// `hook`, `host` (the host terminal's program-status record), or `screen`.
    pub state_source: Option<Source>,
    pub state_detail: Option<String>,
    pub state_kind: Option<WaitKind>,
    /// The chat log the agent's provider hooks reported; null until the first report.
    pub log: Option<String>,
    /// The question the agent's screen shows now, if any; `swarm answer` picks a choice.
    pub prompt: Option<crate::screen::Prompt>,
    /// A quota warning on the current pane, separate from the agent's raw state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub usage_limit: Option<crate::screen::UsageLimit>,
    /// The messages the agent's CLI holds for a later turn, as its screen lists them; absent when
    /// swarm does not read that CLI's queue from the screen (ADR 0130).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub queue: Option<Vec<crate::screen::QueuedMessage>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub runner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub account: Option<String>,
    #[serde(rename = "costUsd", skip_serializing_if = "Option::is_none")]
    pub cost_usd: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tokens: Option<i64>,
}

impl Agent {
    /// A stored agent before reading its pane. Retired adapters have no live panes.
    pub fn from_store(row: crate::store::AgentRow, alive: Option<bool>) -> Self {
        let state_detail = row
            .state
            .as_ref()
            .and_then(AgentState::detail)
            .map(str::to_owned);
        let state_kind = row.state.as_ref().and_then(AgentState::kind);
        Self {
            id: row.id,
            role: row.role,
            pane: row.pane,
            provider: row.provider,
            created_at: row.created_at,
            alive,
            state: row.state,
            state_at_s: row.state_at,
            state_source: row.state_source,
            state_detail,
            state_kind,
            log: row.log,
            prompt: None,
            usage_limit: None,
            queue: None,
            profile: row.profile,
            runner: row.runner,
            model: row.model,
            effort: row.effort,
            account: row.account,
            cost_usd: row.cost_usd,
            tokens: row.tokens,
        }
    }
}

pub fn has_live_usage_limit(agent: &serde_json::Value) -> bool {
    agent["usage_limit"].is_object()
}

#[derive(Debug, Serialize)]
pub struct Message {
    pub seq: i64,
    pub sender: String,
    pub recipient: String,
    pub kind: MessageKind,
    pub body: Option<String>,
    pub created_at: i64,
    pub read: bool,
    /// What the last ring proved: `hook`, `screen`, `seen`, `unconfirmed`, or `unchecked`; null until a
    /// ring ends. More values may come (ADR 0041).
    pub delivery: Option<Delivery>,
}

#[derive(Debug, Serialize)]
pub struct MessageList {
    pub messages: Vec<Message>,
}

#[derive(Debug, Serialize)]
pub struct Session {
    pub id: String,
    pub talk_mode: Option<TalkMode>,
    pub adapter: Option<String>,
    pub cwd: String,
    pub created_at: i64,
    pub chair_provider: Option<String>,
    pub chair_id: Option<String>,
    pub chair_log: Option<String>,
    pub continuation_of: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub branch_of: Option<String>,
    pub agents: i64,
    pub messages: i64,
    pub last_message_at: Option<i64>,
    #[serde(rename = "archivedAt", skip_serializing_if = "Option::is_none")]
    pub archived_at_s: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct SessionList {
    pub sessions: Vec<Session>,
}

/// The folder that holds tmux's sockets, as tmux names it: `$TMUX_TMPDIR` or `/tmp`, resolved,
/// then `tmux-<uid>`.
fn tmux_socket_dir(tmpdir: Option<&str>, uid: u32) -> String {
    let base = tmpdir.filter(|dir| !dir.is_empty()).unwrap_or("/tmp");
    let base = std::fs::canonicalize(base)
        .map_or(base.to_string(), |path| path.to_string_lossy().into_owned());
    format!("{base}/tmux-{uid}")
}

/// The PTY host socket of `session` (ADR 0131). A socket path holds at most 104 bytes on macOS,
/// and a branch build's `runs/<session>/` is longer, so the socket lives in `/tmp/swarm-<uid>`, as
/// tmux's does, under a hash of that runs folder.
pub fn pty_socket_of(
    session: &str,
    uid: u32,
) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    use sha2::Digest;
    use std::os::unix::ffi::OsStrExt;
    let runs = crate::paths::root_dir()?.join(format!("runs/{session}"));
    let hash = sha2::Sha256::digest(runs.as_os_str().as_bytes());
    let name: String = hash[..8].iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!("/tmp/swarm-{uid}/{name}.sock").into())
}

/// The one PTY host socket a Codex seat may reach, resolved as the sandbox sees it, or None. It is
/// the launching chair's host (`SWARM_PTY_HOST`), or for a chair, its own session's host, which
/// its launch starts only after this profile is built. Only this file is allowed, so a seat cannot
/// reach another chat's host.
fn pty_socket(host: Option<&str>, chair_session: Option<&str>, uid: u32) -> Option<String> {
    let path = match host.filter(|host| !host.is_empty()) {
        Some(host) => std::path::PathBuf::from(host),
        None => pty_socket_of(chair_session.filter(|id| !id.is_empty())?, uid).ok()?,
    };
    if let Ok(path) = std::fs::canonicalize(&path) {
        return Some(path.display().to_string());
    }
    // A socket that its host has not bound yet still needs /tmp resolved.
    match (path.strip_prefix("/tmp"), std::fs::canonicalize("/tmp")) {
        (Ok(rest), Ok(tmp)) => Some(tmp.join(rest).display().to_string()),
        _ => Some(path.display().to_string()),
    }
}

mod codex;
mod hooks;
mod launch;
mod owner_choice;
mod refusal;
mod trust;

pub use codex::*;
pub use hooks::*;
pub use launch::*;
pub use refusal::*;
pub use trust::*;

/// The pi extension that writes the streaming message of a turn for the chat (ADR 0131).
pub const PI_LIVE_EXTENSION: &str = include_str!("bus/pi_live.ts");

/// The file where `agent`'s pi writes `{thinking, text}` of its streaming message. Both ids are
/// checked ids, so the path stays in the session's runs folder.
pub fn pi_live_file(root: &std::path::Path, session: &str, agent: &str) -> std::path::PathBuf {
    root.join("runs")
        .join(session)
        .join(format!("{agent}.live"))
}

pub fn pi_children_file(live: &std::path::Path) -> std::path::PathBuf {
    live.with_extension("children")
}

/// A slot holds exactly one Pi session. The call id is data, not a path from a tool result.
pub fn pi_child_dir(
    parent: &std::path::Path,
    call: &str,
    slot: &str,
) -> Option<std::path::PathBuf> {
    if call.is_empty()
        || call.len() > 128
        || !call
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_-|".contains(&b))
        || !matches!(slot, "1" | "2" | "3" | "4")
    {
        return None;
    }
    Some(
        parent
            .with_extension("")
            .join("subagents")
            .join(call)
            .join(slot),
    )
}

/// Which Pi launches pass a Swarm extension with `--extension`.
#[derive(Clone, Copy, PartialEq)]
enum PiLoad {
    /// Loaded through another file, never passed itself.
    Never,
    Always,
    /// A native child is a leaf and has no SWARM_AGENT_ID, so a file that skips workers by that
    /// id loads only in a pane.
    PaneOnly,
}

enum PiSource {
    Static(&'static str),
    Render(fn() -> String),
}

/// Every Pi extension file that a launch writes, with when a Pi loads it.
const PI_EXTENSIONS: [(&str, PiSource, PiLoad); 4] = [
    (
        "swarm-subagents.ts",
        PiSource::Static(include_str!("bus/pi_subagents.ts")),
        PiLoad::Never,
    ),
    (
        "swarm-live.ts",
        PiSource::Render(render_pi_live_extension),
        PiLoad::Always,
    ),
    (
        "swarm-voice-gate.ts",
        PiSource::Static(include_str!("bus/pi_voice_gate.ts")),
        PiLoad::PaneOnly,
    ),
    (
        "swarm-parallel-reminder.ts",
        PiSource::Static(include_str!("bus/pi_parallel_reminder.ts")),
        PiLoad::PaneOnly,
    ),
];

fn render_pi_live_extension() -> String {
    let quoted_description = serde_json::to_string(crate::question::TOOL_DESCRIPTION)
        .expect("string serialization cannot fail");
    let input_schema =
        serde_json::to_string(&crate::question::mcp_tool_definition()["inputSchema"])
            .expect("schema serialization cannot fail");

    PI_LIVE_EXTENSION
        .replace("__SWARM_TOOL_NAME__", crate::question::TOOL_NAME)
        .replace("__SWARM_TOOL_DESCRIPTION__", &quoted_description)
        .replace("__SWARM_INPUT_SCHEMA__", &input_schema)
}

/// Atomic replacement keeps a Pi from reading half an extension during its startup.
/// Returns the files that a pane Pi, or else a native child, must load.
pub fn write_pi_extension(
    root: &std::path::Path,
    pane: bool,
) -> std::io::Result<Vec<std::path::PathBuf>> {
    let folder = root.join("pi");
    std::fs::create_dir_all(&folder)?;

    let mut load = Vec::new();
    for (name, source, loaded) in PI_EXTENSIONS {
        let rendered;
        let content = match source {
            PiSource::Static(raw) => raw,
            PiSource::Render(build) => {
                rendered = build();
                rendered.as_str()
            }
        };

        let path = folder.join(name);
        if std::fs::read_to_string(&path).ok().as_deref() != Some(content) {
            let temp = path.with_extension(format!("{}.tmp", std::process::id()));
            std::fs::write(&temp, content)?;
            std::fs::rename(&temp, &path)?;
        }

        if loaded == PiLoad::Always || (pane && loaded == PiLoad::PaneOnly) {
            load.push(path);
        }
    }
    Ok(load)
}

/// A Codex `config.toml` as text and as TOML.
fn read_codex_config(path: &std::path::Path) -> Result<(String, toml_edit::DocumentMut), String> {
    let existing = read_text(path)?;
    let config = existing.parse().map_err(|error| {
        format!(
            "{} is not valid TOML, so swarm does not edit it: {error}",
            path.display()
        )
    })?;
    Ok((existing, config))
}

/// The timeout of each state hook that swarm passes or writes, in seconds.
const STATE_HOOK_TIMEOUT: u64 = 3;

/// The table `key` of `parent`, added when it is missing. An added `implicit` table writes no
/// header of its own. None when `key` holds a value that is not a table.
fn toml_table<'a>(
    parent: &'a mut dyn toml_edit::TableLike,
    key: &str,
    implicit: bool,
) -> Option<&'a mut dyn toml_edit::TableLike> {
    if parent.get(key).is_none() {
        let mut table = toml_edit::Table::new();
        table.set_implicit(implicit);
        parent.insert(key, toml_edit::Item::Table(table));
    }
    parent.get_mut(key)?.as_table_like_mut()
}

/// This executable's path as a plain string.
fn current_exe_str() -> Result<String, String> {
    std::env::current_exe()
        .map_err(|error| format!("swarm: cannot find executable: {error}"))
        .map(|path| path.to_string_lossy().into_owned())
}

/// This executable's path, single-quoted for a shell command line.
fn quoted_exe() -> Result<String, String> {
    let exe = current_exe_str()?.replace('\'', "'\\''");
    Ok(format!("'{exe}'"))
}

fn chair_hook_command(provider: Provider) -> Result<String, String> {
    let exe = quoted_exe()?;
    // Both CLI SessionStart payloads include a top-level session_id string.
    Ok(format!(
        "id=$(sed -n 's/.*\"session_id\"[[:space:]]*:[[:space:]]*\"\\([A-Za-z0-9-]\\{{1,64\\}}\\)\".*/\\1/p'); [ -n \"$id\" ] && {exe} session chair {provider}:\"$id\""
    ))
}

const CLAUDE_STATE_EVENTS: [&str; 8] = [
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Elicitation",
    "Notification",
    "Stop",
    "StopFailure",
];

const CODEX_STATE_EVENTS: [&str; 6] = [
    "UserPromptSubmit",
    "PreToolUse",
    "PostToolUse",
    "PermissionRequest",
    "Stop",
    "Interrupt",
];

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managed::changed_error;

    fn role(provider: Provider) -> crate::config::Runner {
        crate::config::Runner {
            provider,
            model: "model-1".into(),
            effort: "high".into(),
            sandbox: None,
            approval: None,
            permission: None,
        }
    }

    /// Setup for one file as `swarm setup hooks` does it: no write while the file has a conflict.
    /// Apply `plan` through the module with a store of its own; whether the file changed.
    fn set_up(plan: Result<FilePlan, String>) -> Result<bool, String> {
        apply(&[plan?]).map(|changed| !changed.is_empty())
    }

    fn apply(plans: &[FilePlan]) -> Result<Vec<std::path::PathBuf>, String> {
        let store = crate::store::open(std::path::Path::new(":memory:")).unwrap();
        crate::managed::apply(
            &store,
            &plans.iter().cloned().map(Into::into).collect::<Vec<_>>(),
        )
    }

    /// A launch's trust write as `write_trust` makes it, with a store of its own; whether the
    /// file changed.
    fn trusted(plan: impl Fn() -> Result<FilePlan, String>) -> Result<bool, String> {
        let store = crate::store::open(std::path::Path::new(":memory:")).unwrap();
        write_trust(&store, plan).map(|plan| plan.is_some())
    }

    fn ensure_codex_trust(home: &std::path::Path, dir: &std::path::Path) -> Result<bool, String> {
        trusted(|| codex_trust_plan(home, dir))
    }

    fn ensure_claude_trust(
        config: &std::path::Path,
        dir: &std::path::Path,
    ) -> Result<bool, String> {
        trusted(|| claude_trust_plan(config, dir))
    }

    fn ensure_agy_trust(settings: &std::path::Path, dir: &std::path::Path) -> Result<bool, String> {
        trusted(|| agy_trust_plan(settings, dir))
    }

    fn strings(args: &[&str]) -> Vec<String> {
        args.iter().map(|arg| arg.to_string()).collect()
    }

    mod hooks;
    mod launch;
    mod launch_codex;
    mod owner_choice;
    mod policy;
    mod trust;
    mod trust_targets;
}
