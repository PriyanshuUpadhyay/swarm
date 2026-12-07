//! flow-wrap's command line.

use super::boundary::{self, Agent};
use paperclip_flow::cli::{
    AGENT, COMMAND_START, PUSH_APPROVED, PUSH_REFUSED, STATE_DIR, TIME_LIMIT_SECS,
};
use std::{ffi::OsString, path::PathBuf};

pub(super) struct Args {
    pub(super) state: PathBuf,
    pub(super) limit: u64,
    pub(super) agent: Option<Agent>,
    pub(super) command: Vec<OsString>,
}

/// Both forms: a run, and the owner's answer to a push that a run held back, which
/// flow-watchdog's approve-push and refuse-push run.
pub(super) fn usage() -> String {
    let agents = boundary::AGENTS.map(Agent::name);
    format!(
        "usage: flow-wrap {STATE_DIR} DIR {TIME_LIMIT_SECS} N [{AGENT} {}] {COMMAND_START} CMD [ARGS...]
       flow-wrap <{PUSH_APPROVED} | {PUSH_REFUSED}> {STATE_DIR} DIR RUN_ID",
        agents.join("|")
    )
}

pub(super) fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Args> {
    let (mut state, mut limit, mut agent) = (None, None, None);

    while let Some(arg) = args.next() {
        match arg.to_str()? {
            STATE_DIR if state.is_none() => state = Some(PathBuf::from(args.next()?)),
            TIME_LIMIT_SECS if limit.is_none() => {
                limit = Some(args.next()?.to_str()?.parse().ok()?)
            }
            AGENT if agent.is_none() => agent = Some(Agent::parse(args.next()?.to_str()?)?),
            COMMAND_START => {
                let command: Vec<_> = args.collect();
                if command.is_empty() {
                    return None;
                }

                return Some(Args {
                    state: state?,
                    limit: limit?,
                    agent,
                    command,
                });
            }
            _ => return None,
        }
    }
    None
}
