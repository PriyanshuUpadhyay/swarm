//! Shared Swarm profile runner lookup and translation for `flow-wrap --profile` and the
//! `accounts` setup row.

use crate::group;
use serde_json::Value;
use std::{path::Path, process::Command, time::Instant};

pub const CLAUDE_BRIDGE: &str = "claude-bridge/";
pub const DEFAULT_MODEL: &str = "default";
pub const MAX_ROLES: u64 = 256 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RunnerKind {
    Claude,
    Codex,
    Pi,
}

impl RunnerKind {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Pi => "pi",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRunner {
    pub kind: RunnerKind,
    pub model: String,
    pub effort: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileLookup {
    Found(ResolvedRunner),
    Unsupported,
    Missing,
}

/// Map a Swarm runner JSON object (`provider`, `model`, `effort`) into a runner that flow-wrap
/// can box. `pi` with `claude-bridge/<model>` translates to native `claude` so Claude profiles
/// keep their top model and multi-account switching inside the box.
pub fn parse_runner(runner: &Value) -> Option<ResolvedRunner> {
    let provider = runner["provider"].as_str()?;
    let model = runner["model"].as_str().unwrap_or_default();
    let effort = runner["effort"].as_str().unwrap_or_default().to_owned();

    let (kind, model) = match provider {
        "claude" => (RunnerKind::Claude, model.to_owned()),
        "codex" => (RunnerKind::Codex, model.to_owned()),
        "pi" => match model.strip_prefix(CLAUDE_BRIDGE) {
            Some(claude_model) if !claude_model.is_empty() => {
                (RunnerKind::Claude, claude_model.to_owned())
            }
            Some(_) => return None,
            None if !model.is_empty() && model != DEFAULT_MODEL && model.contains('/') => {
                (RunnerKind::Pi, model.to_owned())
            }
            None => return None,
        },
        _ => return None,
    };

    Some(ResolvedRunner {
        kind,
        model,
        effort,
    })
}

/// Find `profile` in `swarm roles --json` output and pick its first runner supported by flow-wrap.
pub fn lookup_in_roles(all: &Value, profile: &str) -> ProfileLookup {
    let Some(entry) = all["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["name"].as_str() == Some(profile))
    else {
        return ProfileLookup::Missing;
    };

    let runners = entry["runners"].as_array();
    for runner in runners.into_iter().flatten() {
        if let Some(resolved) = parse_runner(runner) {
            return ProfileLookup::Found(resolved);
        }
    }
    ProfileLookup::Unsupported
}

/// Run `program` with `args` bounded by `deadline`, `max_bytes`, and `stopped`, and parse JSON.
pub fn swarm_json(
    program: &Path,
    args: &[&str],
    deadline: Instant,
    max_bytes: u64,
    stopped: &dyn Fn() -> bool,
) -> Option<Value> {
    let mut cmd = Command::new(program);
    cmd.args(args);
    match group::output_until_stopped(&mut cmd, deadline, max_bytes, stopped) {
        Ok((status, output)) if status.success() => serde_json::from_slice(&output).ok(),
        _ => None,
    }
}
