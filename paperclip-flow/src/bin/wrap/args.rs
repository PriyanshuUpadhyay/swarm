//! flow-wrap's command line.

use super::boundary::{self, Agent};
use paperclip_flow::cli::{
    AGENT, CHECK_AGENT_USER, COMMAND_START, PRINT_AGENT_USER_FACTS, PROBE, PROFILE, PUSH_APPROVED,
    PUSH_REFUSED, STATE_DIR, TIME_LIMIT_SECS,
};
pub(super) use paperclip_flow::cli::{WrapArgs as Args, parse_wrap_args as parse};
use std::{ffi::OsString, path::PathBuf};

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
