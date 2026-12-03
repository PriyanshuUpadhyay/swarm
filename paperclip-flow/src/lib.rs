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
//! - `runfile` works with atomic run records.
//! - `needs::{upsert, set_handled, link_newer, list}` work with version-1 needs-you state.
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
    pub const STOP: &str = "stop";
    pub const TURN_ON: &str = "turn-on";
    pub const RESOLVE: &str = "resolve";
}

mod flow_event;
pub mod group;
pub mod keychain;
pub mod killswitch;
pub mod lock;
pub mod needs;
pub mod page;
pub mod paperclip;
#[cfg(feature = "receiver")]
pub mod receiver;
mod receiver_config;
pub mod resolve;
pub mod runfile;

#[cfg(test)]
#[path = "../tests/common/mod.rs"]
mod test_support;

use serde_json::Value;
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

const INVALID_RUN_FILE: &str = "invalid flow run file";

pub(crate) fn time_left(deadline: Instant) -> io::Result<Duration> {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        Err(io::ErrorKind::TimedOut.into())
    } else {
        Ok(remaining)
    }
}

pub(crate) fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

pub(crate) fn read_json(path: &Path) -> io::Result<Value> {
    let file = fs::File::open(path)?;
    serde_json::from_reader(file).map_err(|error| match error.io_error_kind() {
        Some(kind) => kind.into(),
        None => invalid("invalid flow state JSON"),
    })
}

pub(crate) fn write_json(path: &Path, value: &Value) -> io::Result<()> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| invalid(INVALID_RUN_FILE))?;

    let (temp, mut file) = loop {
        let serial = SERIAL.fetch_add(1, Ordering::Relaxed);
        let temp = path.with_file_name(format!(".{name}.{}.{serial}.tmp", std::process::id()));
        match OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(&temp)
        {
            Ok(file) => break (temp, file),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    };

    let result = (|| {
        serde_json::to_writer(&mut file, value).map_err(io::Error::other)?;
        file.write_all(b"\n")?;
        fs::rename(&temp, path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}
