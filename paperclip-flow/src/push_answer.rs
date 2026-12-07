//! `push-answers/<run_id>.json`: the progress of the owner's answer to a held push
//! ([`state/push.md`](../state/push.md), "Push answer").

use crate::{invalid, paperclip::path_id, read_json, runfile::unix_secs, write_json};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io,
    path::{Path, PathBuf},
};

const FOLDER: &str = "push-answers";
pub const PUSHING: &str = "pushing";
pub const FAILED: &str = "failed";
/// A push takes at most 600 s and a fork 60 s (`wrap/approve.rs`); a `pushing` file older than
/// this belongs to an answer that ended without its last write.
pub const RUNNING_SECS: u64 = 700;
const ERROR_LIMIT: usize = 240;

fn path(state: &Path, run_id: &str) -> io::Result<PathBuf> {
    Ok(state
        .join(FOLDER)
        .join(format!("{}.json", path_id(run_id)?)))
}

/// The answer file of `run_id`, if any.
pub fn read(state: &Path, run_id: &str) -> io::Result<Option<Value>> {
    match read_json(&path(state, run_id)?) {
        Ok(Value::Object(fields)) => Ok(Some(Value::Object(fields))),
        Ok(_) => Err(invalid("invalid push answer")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// Whether `answer` is a push that may still run at `now`.
pub fn is_running(answer: &Value, now: u64) -> bool {
    answer["state"] == PUSHING
        && answer["at_unix_secs"]
            .as_u64()
            .is_some_and(|at| now.saturating_sub(at) < RUNNING_SECS)
}

pub enum Claim {
    Taken,
    /// Another answer of this run still runs.
    Running,
}

/// Claim the answer of `run_id` for `pid`. `pid` null is serve's claim before it starts
/// flow-watchdog; flow-watchdog takes over a running claim whose `pid` is null. A failed or
/// ended answer is replaced.
pub fn claim(state: &Path, run_id: &str, approve: bool, pid: Option<u32>) -> io::Result<Claim> {
    let path = path(state, run_id)?;
    fs::create_dir_all(state.join(FOLDER))?;
    let now = unix_secs();
    let record = json!({
        "approve": approve, "state": PUSHING, "at_unix_secs": now, "pid": pid, "error": null,
    });

    match OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(_) => (),
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            let old = read(state, run_id)?.unwrap_or(Value::Null);
            let serve_claim = old["pid"].is_null() && pid.is_some();
            if is_running(&old, now) && !serve_claim {
                return Ok(Claim::Running);
            }
        }
        Err(error) => return Err(error),
    }
    write_json(&path, &record)?;
    Ok(Claim::Taken)
}

/// Record a failed answer with one line of its error; the entry stays open.
pub fn fail(state: &Path, run_id: &str, error: &str) -> io::Result<()> {
    let line = error
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("the push answer failed");
    let line: String = line
        .chars()
        .filter(|c| !c.is_control())
        .take(ERROR_LIMIT)
        .collect();

    let mut record = read(state, run_id)?.unwrap_or_else(|| json!({}));
    record["state"] = FAILED.into();
    record["at_unix_secs"] = unix_secs().into();
    record["error"] = line.into();
    write_json(&path(state, run_id)?, &record)
}

/// Remove the answer file after a success.
pub fn clear(state: &Path, run_id: &str) -> io::Result<()> {
    match fs::remove_file(path(state, run_id)?) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// The page view of an answer: `{state, at_unix_secs, error}`. A `pushing` answer past
/// `RUNNING_SECS` shows as failed, so the page offers the buttons again.
pub(crate) fn view(answer: &Value, now: u64) -> Value {
    let stale = answer["state"] == PUSHING && !is_running(answer, now);
    json!({
        "state": if stale { FAILED } else { answer["state"].as_str().unwrap_or(FAILED) },
        "at_unix_secs": answer["at_unix_secs"],
        "error": if stale { json!("the push answer did not finish") } else { answer["error"].clone() },
    })
}
