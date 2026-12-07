//! flow-wrap's command line.

use super::boundary::{self, Agent};
use paperclip_flow::cli::{
    AGENT, CHECK_AGENT_USER, COMMAND_START, PRINT_AGENT_USER_FACTS, PUSH_APPROVED, PUSH_REFUSED,
    STATE_DIR, TIME_LIMIT_SECS,
};
use std::{ffi::OsString, path::PathBuf};

pub(super) struct Args {
    pub(super) state: PathBuf,
    pub(super) limit: u64,
    pub(super) agent: Option<Agent>,
    pub(super) command: Vec<OsString>,
}

/// Every form: a run; the owner's answer to a push that a run held back, which flow-watchdog's
/// approve-push and refuse-push run; and the read-back and the facts of the agent user.
pub(super) fn usage() -> String {
    let agents = boundary::AGENTS.map(Agent::name);
    format!(
        "usage: flow-wrap {STATE_DIR} DIR {TIME_LIMIT_SECS} N [{AGENT} {}] {COMMAND_START} CMD [ARGS...]
       flow-wrap <{PUSH_APPROVED} | {PUSH_REFUSED}> {STATE_DIR} DIR RUN_ID
       flow-wrap {STATE_DIR} DIR {CHECK_AGENT_USER}
       flow-wrap {PRINT_AGENT_USER_FACTS}",
        agents.join("|")
    )
}

/// The state folder of `--state-dir DIR --check-agent-user`.
pub(super) fn state_of_check_agent_user(args: &[OsString]) -> Option<PathBuf> {
    match args {
        [flag, state, check] if flag == STATE_DIR && check == CHECK_AGENT_USER => {
            Some(PathBuf::from(state))
        }
        _ => None,
    }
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
