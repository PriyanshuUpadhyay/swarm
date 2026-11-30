//! Stage 0 flow primitives.
//!
//! - `group::{identity, members, process_start}` read live process identities.
//! - `group::{child_status, wait}` observe a child without reaping it.
//! - `group::{stop, stop_verified}` stop an owned or independently verified group.
//! - `lock::exclusive` holds an exclusive lock while the returned file is open.
//! - `paperclip::Client::{new, request, issue_for_run, set_status, block, comment, free}`
//!   send loopback JSON requests. `Response::require_success` checks the HTTP status;
//!   `paperclip::path_id` validates identifiers used in paths.
//! - `runfile::RunFile::{read, write}` work with atomic run records.
//!   `runfile::unix_secs` supplies wall-clock timestamps.
//! - `needs::{append, append_or_report, list}` work with locked needs-you state.
//!
//! Run records supplement the leader's whole-second time with `wrapper_start_marker`
//! and `group_members` (`{pid, start_marker}` pairs). Markers record process start
//! time at the OS's precision, in Unix microseconds. A watchdog must find a live
//! member with the same PID, start marker and group before it sends either signal.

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
