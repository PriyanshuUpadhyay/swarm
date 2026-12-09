//! flow-wrap's command line.

use super::boundary::{self, Agent};
use paperclip_flow::cli::{
    AGENT, CHECK_AGENT_USER, COMMAND_START, PRINT_AGENT_USER_FACTS, PROBE, PROFILE, PUSH_APPROVED,
    PUSH_REFUSED, STATE_DIR, TIME_LIMIT_SECS,
};
use std::{ffi::OsString, path::PathBuf};

pub(super) struct Args {
    pub(super) state: PathBuf,
    pub(super) limit: u64,
    pub(super) agent: Option<Agent>,
    pub(super) profile: Option<String>,
    pub(super) command: Vec<OsString>,
}

/// Every form: a run; the owner's answer to a push that a run held back, which flow-watchdog's
/// approve-push and refuse-push run; the read-back and the facts of the agent user; and the box
/// probe.
pub(super) fn usage() -> String {
    let agents = boundary::AGENTS.map(Agent::name);
    format!(
        "usage: flow-wrap {STATE_DIR} DIR {TIME_LIMIT_SECS} N [{AGENT} {}] {COMMAND_START} CMD [ARGS...]
       flow-wrap {STATE_DIR} DIR {TIME_LIMIT_SECS} N {PROFILE} NAME {COMMAND_START} PROMPT
       flow-wrap <{PUSH_APPROVED} | {PUSH_REFUSED}> {STATE_DIR} DIR RUN_ID
       flow-wrap {STATE_DIR} DIR {CHECK_AGENT_USER}
       flow-wrap {STATE_DIR} DIR {PROBE}
       flow-wrap {PRINT_AGENT_USER_FACTS}",
        agents.join("|")
    )
}

/// A check that takes only the state folder: `--check-agent-user` or `--probe`.
pub(super) enum Check {
    AgentUser,
    Probe,
}

/// The state folder and the check of `--state-dir DIR --check-agent-user|--probe`.
pub(super) fn state_and_check(args: &[OsString]) -> Option<(PathBuf, Check)> {
    let [flag, state, check] = args else {
        return None;
    };
    let check = match check.to_str()? {
        CHECK_AGENT_USER => Check::AgentUser,
        PROBE => Check::Probe,
        _ => return None,
    };
    (flag == STATE_DIR).then(|| (PathBuf::from(state), check))
}

pub(super) fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Args> {
    let (mut state, mut limit, mut agent, mut profile) = (None, None, None, None);

    while let Some(arg) = args.next() {
        match arg.to_str()? {
            STATE_DIR if state.is_none() => state = Some(PathBuf::from(args.next()?)),
            TIME_LIMIT_SECS if limit.is_none() => {
                limit = Some(args.next()?.to_str()?.parse().ok()?)
            }
            AGENT if agent.is_none() && profile.is_none() => {
                agent = Some(Agent::parse(args.next()?.to_str()?)?)
            }
            PROFILE if profile.is_none() && agent.is_none() => {
                let name = args.next()?.into_string().ok()?;
                if name.is_empty() {
                    return None;
                }
                profile = Some(name);
            }
            COMMAND_START => {
                let command: Vec<_> = args.collect();
                if profile.is_some() {
                    if command.len() != 1 || command[0].is_empty() {
                        return None;
                    }
                } else if command.is_empty() {
                    return None;
                }

                return Some(Args {
                    state: state?,
                    limit: limit?,
                    agent,
                    profile,
                    command,
                });
            }
            _ => return None,
        }
    }
    None
}
