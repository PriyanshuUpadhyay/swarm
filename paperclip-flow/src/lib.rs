//! Stage 0 flow primitives.
//!
//! - `group::{identity, members, process_start}` read live process identities.
//! - `group::{child_status, wait}` observe a child without reaping it.
//! - `group::{stop, stop_verified}` stop an owned or independently verified group.
//! - `lock::exclusive` holds an exclusive lock while the returned file is open.
//! - `paperclip::Client::{new, request, issue_for_run, set_status, block, comment, free}`
//!   send loopback JSON requests. `Response::require_success` checks the HTTP status;
//!   `paperclip::path_id` validates identifiers used in paths.
//!
//! - `runfile::RunFile::{read, write}` work with atomic run records.
//!   `runfile::{dir, path, settled}` name the records on disk.
//!   `runfile::unix_secs` supplies wall-clock timestamps.
//! - `needs::{append, append_or_report, list}` work with locked needs-you state.
//!
//! Run records supplement the leader's whole-second time with `wrapper_start_marker`
//! and `group_members` (`{pid, start_marker}` pairs). Markers record process start
//! time at the OS's precision, in Unix microseconds. A watchdog must find a live
//! member with the same PID, start marker and group before it sends either signal.

pub mod cli {
    pub const HELP: &str = "--help";
    pub const SHORT_HELP: &str = "-h";

    pub fn is_help(arg: &std::ffi::OsStr) -> bool {
        matches!(arg.to_str(), Some(HELP | SHORT_HELP))
    }

    pub const STATE_DIR: &str = "--state-dir";
    pub const TIME_LIMIT_SECS: &str = "--time-limit-secs";
    pub const PUBLISH: &str = "--publish";
    pub const COMMAND_START: &str = "--";
    pub const TICK_SECS: &str = "--tick-secs";
    pub const API_URL: &str = "--api-url";
    pub const AGENT_ID: &str = "--agent-id";

    pub const RUN: &str = "run";
    pub const ONCE: &str = "once";
    pub const LIST: &str = "list";
    pub const FREE: &str = "free";
}

pub mod group;
pub mod lock;
pub mod needs;
pub mod paperclip;
pub mod runfile;

use std::{
    io,
    time::{Duration, Instant},
};

pub(crate) fn time_left(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(remaining)
    }
}
