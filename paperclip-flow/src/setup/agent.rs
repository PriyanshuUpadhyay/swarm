//! The two setup rows of Phase 1c, `agent_user` and `box`, and the box's action. serve reaches
//! the agent user only through flow-wrap's two read-backs, and passes no sudo.

use super::{Checks, Env, ProbeCheck, Row, SetupError, State, text};
use crate::{
    agent_user,
    cli::{CHECK_AGENT_USER, PROBE, STATE_DIR},
};
use serde_json::{Map, Value};
use std::{
    io,
    path::Path,
    process::{Command, ExitStatus},
    time::Instant,
};

/// `flow-wrap --check-agent-user`, the read-back of Phase 1c: one start of the agent profile as
/// the agent user, through its sudoers rule, in a scratch run folder. serve passes no sudo, and
/// only the owner can make the user (`sudo agent-user.sh install` in Terminal.app).
pub(super) fn agent_user_row(state: &Path, env: &Env, deadline: Instant) -> Row {
    let row = |state, detail: &str| Row::new("agent_user", state, detail);
    let set_up = |state, detail: &str| row(state, detail).act("agent_user", "Set up");
    if !env.flow_bin.join("flow-wrap").is_file() {
        return row(State::Waiting, "Install the background jobs first");
    }

    let Ok((status, text)) = run_wrap(state, env, CHECK_AGENT_USER, deadline) else {
        return set_up(
            State::Down,
            "flow-wrap --check-agent-user did not finish in time",
        );
    };

    let text = String::from_utf8_lossy(&text);
    let cause = text.trim();
    let cause = cause.strip_prefix("agent user: ").unwrap_or(cause);
    match cause {
        _ if status.success() => row(
            State::Ok,
            &format!("{} runs each boxed step", agent_user::AGENT_USER),
        ),
        agent_user::MISSING => set_up(State::NeedsAction, "Not set up"),
        "" => set_up(State::Down, "flow-wrap --check-agent-user failed"),
        cause => set_up(State::Down, cause),
    }
}

/// The last `flow-wrap --probe` of this serve. It needs the agent user and both addresses.
pub(super) fn box_row(config: &Map<String, Value>, checks: &Checks, agent_user_ok: bool) -> Row {
    let row = |state, detail: String| Row::new("box", state, detail);
    let urls = ["paperclip_api_url", "agent_api_url"].map(|name| text(config, name));
    if urls.contains(&None) {
        return row(
            State::Waiting,
            "Save the Paperclip and flow-proxy addresses first".into(),
        );
    }
    if !agent_user_ok {
        return row(State::Waiting, "Set up the agent user first".into());
    }

    match checks.probe() {
        None => row(
            State::NeedsAction,
            "Not checked since swarm serve started".into(),
        ),
        Some(check) if check.ok => row(State::Ok, check.lines.join("; ")),
        Some(check) => row(State::Down, check.lines.join("; ")),
    }
    .act("box", "Run probe")
}

/// `flow-wrap --probe`, which starts the agent profile as a run does, as the agent user, and
/// checks what it blocks. serve passes no sudo; flow-wrap uses the agent user's rule itself.
pub(super) fn probe(
    state: &Path,
    env: &Env,
    checks: &Checks,
    deadline: Instant,
) -> Result<(), SetupError> {
    if !env.flow_bin.join("flow-wrap").is_file() {
        return Err(SetupError::Local("Flow binaries are not installed".into()));
    }

    let failed = |line: &str| ProbeCheck {
        ok: false,
        lines: vec![line.into()],
    };
    let check = match run_wrap(state, env, PROBE, deadline) {
        Ok((_, text)) => serde_json::from_slice::<Value>(&text)
            .ok()
            .and_then(|answer| probe_check(&answer))
            .unwrap_or_else(|| failed("flow-wrap --probe gave no result")),
        Err(_) => failed("flow-wrap --probe did not finish in time"),
    };

    checks.save_probe(check);
    Ok(())
}

/// `flow-wrap --state-dir STATE FLAG`, and its exit and stdout.
fn run_wrap(
    state: &Path,
    env: &Env,
    flag: &str,
    deadline: Instant,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    let mut command = Command::new(env.flow_bin.join("flow-wrap"));
    command.arg(STATE_DIR).arg(state).arg(flag);
    crate::group::output_until(&mut command, deadline, 64 * 1024)
}

/// The line of each check, `name: seen`; a failed probe keeps only its failed checks.
fn probe_check(answer: &Value) -> Option<ProbeCheck> {
    let ok = answer["ok"].as_bool()?;
    let lines = answer["checks"]
        .as_array()?
        .iter()
        .filter(|check| ok || check["ok"] != true)
        .map(|check| {
            let name = check["name"].as_str().unwrap_or("check");
            format!("{name}: {}", check["seen"].as_str().unwrap_or("no result"))
        })
        .collect::<Vec<_>>();
    (!lines.is_empty()).then_some(ProbeCheck { ok, lines })
}
