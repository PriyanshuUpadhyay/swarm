//! Command dispatch and CLI helpers.

use std::env;
use swarm::agent_state::{AgentState, Source, WaitKind};
use swarm::message::{Delivery, Kind, NoticeKind, TalkMode};
use swarm::providers::Provider;

#[cfg(feature = "serve")]
use crate::serve;

mod accounts;
pub(crate) use accounts::*;

mod answer;
pub(crate) use answer::*;

mod board;
pub(crate) use board::*;

mod board_hints;
pub(crate) use board_hints::*;

mod board_sources;
pub(crate) use board_sources::*;

mod chair_idle;
pub(crate) use chair_idle::*;

mod close;
pub(crate) use close::*;

mod commands_info;
pub(crate) use commands_info::*;

mod commands_launch;
pub(crate) use commands_launch::*;

mod commands_pane;
pub(crate) use commands_pane::*;

mod commands_session;
pub(crate) use commands_session::*;

mod context;
pub(crate) use context::*;

mod delivery;
pub(crate) use delivery::*;

mod dispatch;
#[cfg(feature = "serve")]
mod transcript_worker;

pub(crate) fn run(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    if env::var_os("SWARM_PI_NATIVE_CHILD").is_some()
        && !matches!(args, [command, ..] if command == "guard")
    {
        return Err("swarm: a native Pi child cannot use Swarm commands".into());
    }
    #[cfg(feature = "serve")]
    if let [command, rest @ ..] = args
        && command == "_transcript-worker"
    {
        let status = transcript_worker::run(rest);
        if status != 0 {
            std::process::exit(status);
        }
        return Ok(());
    }
    if let [command, rest @ ..] = args
        && command == "_pi-child-argv"
    {
        return commands_launch::pi::child_argv(rest);
    }
    dispatch::run(args)
}

mod doctor;
pub(crate) use doctor::*;

mod hooks;
pub(crate) use hooks::*;

mod listing;
pub(crate) use listing::*;

mod logs;
pub(crate) use logs::*;

mod maintenance;
pub(crate) use maintenance::*;

mod resume;
pub(crate) use resume::*;

mod managed_hooks;
pub(crate) use managed_hooks::*;

mod notices;
pub(crate) use notices::*;

mod permission;
pub(crate) use permission::*;

mod read_screen;
pub(crate) use read_screen::*;

mod pi_packages;
mod pi_version;

mod pty;
pub(crate) use pty::*;
mod pty_host;
pub(crate) use pty_host::client as pty_client;
pub(crate) use pty_host::{ensure as ensure_pty_host, headless as pty_host_headless};

mod ring;
pub(crate) use ring::*;

mod task;
pub(crate) use task::*;

mod roles;
pub(crate) use roles::*;

mod setup;
pub(crate) use setup::*;

mod setup_plan;
pub(crate) use setup_plan::*;

mod spawn;
pub(crate) use spawn::*;

mod sweep;
pub(crate) use sweep::*;

mod trust;
pub(crate) use trust::*;

#[cfg(test)]
mod test_support;
