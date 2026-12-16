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

mod command;
pub(crate) use command::Cli;
pub(crate) use command::*;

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

mod mcp;
pub(crate) use mcp::*;

mod notices;
pub(crate) use notices::*;

mod permission;
pub(crate) use permission::*;

mod read_screen;
pub(crate) use read_screen::*;

mod pi_packages;

mod pty;
pub(crate) use pty::*;
mod pty_host;
#[cfg(feature = "serve")]
pub(crate) use pty_host::archived_too_long;
pub(crate) use pty_host::client as pty_client;
pub(crate) use pty_host::{ensure as ensure_pty_host, headless as pty_host_headless};

mod ring;
pub(crate) use ring::*;

mod task;
pub(crate) use task::*;

mod todo;
pub(crate) use todo::*;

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
