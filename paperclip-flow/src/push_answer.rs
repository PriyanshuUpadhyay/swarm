//! `push-answers/<run_id>.json`: the progress of the owner's answer to a held push
//! ([`state/push.md`](../state/push.md), "Push answer").

use crate::{
    invalid,
    lock::{self, STATE_LOCK_WAIT},
    paperclip::path_id,
    read_json,
    runfile::unix_secs,
    write_json,
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const FOLDER: &str = "push-answers";
const LOCK_FILE: &str = "push-answers.lock";
pub const PUSHING: &str = "pushing";
pub const FAILED: &str = "failed";
/// flow-wrap's limit of the owner's push (`wrap/owner_push.rs`).
pub const OWNER_PUSH_LIMIT: Duration = Duration::from_secs(600);
/// flow-wrap's limit of the fork that an approval may make first (`wrap/approve.rs`).
pub const FORK_LIMIT: Duration = Duration::from_secs(60);
/// A `pushing` file older than this belongs to an answer that ended without its last write: the
/// push and the fork, and a margin for flow-wrap's start and end.
pub const RUNNING_SECS: u64 = OWNER_PUSH_LIMIT.as_secs() + FORK_LIMIT.as_secs() + 40;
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

/// serve's claim, which flow-watchdog has not taken over yet.
fn is_serve_claim(answer: &Value) -> bool {
    answer["state"] == PUSHING && answer["pid"].is_null()
}

pub enum Claim {
    Taken,
    /// Another answer of this run still runs.
    Running,
}

/// One read, check and write of the answer files at a time, so two answers of a run cannot both
/// pass the check. `write_json` renames a whole file in, so no reader sees half of one.
fn locked<T>(state: &Path, change: impl FnOnce() -> io::Result<T>) -> io::Result<T> {
    fs::create_dir_all(state.join(FOLDER))?;
    let _lock = lock::exclusive(&state.join(LOCK_FILE), Instant::now() + STATE_LOCK_WAIT)?;
    change()
}

/// Claim the answer of `run_id` for `pid`. `pid` null is serve's claim before it starts
/// flow-watchdog; flow-watchdog takes over a running claim whose `pid` is null. A failed or
/// ended answer is replaced, and so is a file that cannot be read.
pub fn claim(state: &Path, run_id: &str, approve: bool, pid: Option<u32>) -> io::Result<Claim> {
    let path = path(state, run_id)?;
    locked(state, || {
        let now = unix_secs();
        let old = read(state, run_id).ok().flatten().unwrap_or(Value::Null);
        let take_over = pid.is_some() && is_serve_claim(&old);
        if is_running(&old, now) && !take_over {
            return Ok(Claim::Running);
        }

        let record = json!({
            "approve": approve, "state": PUSHING, "at_unix_secs": now, "pid": pid, "error": null,
        });
        write_json(&path, &record)?;
        Ok(Claim::Taken)
    })
}

/// Record a failed answer with one line of its error; the entry stays open.
pub fn fail(state: &Path, run_id: &str, error: &str) -> io::Result<()> {
    locked(state, || write_failure(state, run_id, error))
}

/// `fail`, only while serve's claim is still there: flow-watchdog ended before it took the
/// answer over, so nothing else will write the end.
pub fn fail_serve_claim(state: &Path, run_id: &str, error: &str) -> io::Result<()> {
    locked(state, || match read(state, run_id)? {
        Some(answer) if is_serve_claim(&answer) => write_failure(state, run_id, error),
        _ => Ok(()),
    })
}

fn write_failure(state: &Path, run_id: &str, error: &str) -> io::Result<()> {
    let mut record = read(state, run_id)
        .ok()
        .flatten()
        .unwrap_or_else(|| json!({}));
    record["state"] = FAILED.into();
    record["at_unix_secs"] = unix_secs().into();
    record["error"] = error_line(error).into();
    write_json(&path(state, run_id)?, &record)
}

/// The last line of `error`, with no control character and no `user:password@` of a URL, at most
/// ERROR_LIMIT characters: git names the remote URL in its errors.
pub fn error_line(error: &str) -> String {
    let line = error
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .unwrap_or("the push answer failed");
    without_url_login(line)
        .chars()
        .filter(|c| !c.is_control())
        .take(ERROR_LIMIT)
        .collect()
}

/// Copy flow-wrap's stderr to `out` to its end, each line through `error_line`, and return the
/// last line that is not blank. A byte that is not UTF-8 is replaced, so a git message in another
/// encoding cannot end the copy while the push still runs. A failed write to `out` is ignored.
pub fn relay(mut from: impl BufRead, mut out: impl Write) -> io::Result<Option<String>> {
    let mut last = None;
    let mut bytes = Vec::new();
    while from.read_until(b'\n', &mut bytes)? > 0 {
        let text = String::from_utf8_lossy(&bytes);
        if !text.trim().is_empty() {
            let line = error_line(&text);
            let _ = writeln!(out, "{line}");
            last = Some(line);
        }
        bytes.clear();
    }
    Ok(last)
}

/// `text` with the login part of each URL removed: `https://user:token@host/x` becomes
/// `https://host/x`.
fn without_url_login(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("://") {
        let (head, tail) = rest.split_at(start + 3);
        out.push_str(head);

        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '/' | '\'' | '"' | '<' | '>'))
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        out.push_str(
            authority
                .rsplit_once('@')
                .map_or(authority, |(_, host)| host),
        );
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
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
    let error = match answer["error"].as_str() {
        _ if stale => Some("the push answer did not finish".to_owned()),
        Some(error) => Some(error_line(error)),
        None => None,
    };
    json!({
        "state": if stale { FAILED } else { answer["state"].as_str().unwrap_or(FAILED) },
        "at_unix_secs": answer["at_unix_secs"],
        "error": error,
    })
}

#[cfg(test)]
mod tests {
    use super::{Claim, FAILED, PUSHING, claim, fail, fail_serve_claim, read};
    use crate::test_support::TempDir;
    use std::fs;

    fn state_of(dir: &TempDir, run: &str) -> String {
        read(dir.path(), run).unwrap().unwrap()["state"]
            .as_str()
            .unwrap()
            .to_owned()
    }

    #[test]
    fn a_claim_waits_for_a_running_answer_and_replaces_an_ended_one() {
        let dir = TempDir::new();
        let state = dir.path();
        assert!(matches!(claim(state, "r1", true, None), Ok(Claim::Taken)));
        // A second page answer loses; flow-watchdog, with its pid, takes serve's claim over.
        assert!(matches!(claim(state, "r1", true, None), Ok(Claim::Running)));
        assert!(matches!(
            claim(state, "r1", true, Some(7)),
            Ok(Claim::Taken)
        ));
        assert!(matches!(
            claim(state, "r1", true, Some(8)),
            Ok(Claim::Running)
        ));

        fail(state, "r1", "push failed").unwrap();
        assert!(matches!(claim(state, "r1", false, None), Ok(Claim::Taken)));

        // An empty file left by a crash does not block the next answer.
        fs::write(state.join("push-answers/r2.json"), "").unwrap();
        assert!(matches!(claim(state, "r2", true, None), Ok(Claim::Taken)));
        assert_eq!(state_of(&dir, "r2"), PUSHING);
    }

    #[test]
    fn the_end_of_the_watchdog_fails_only_a_claim_it_did_not_take() {
        let dir = TempDir::new();
        let state = dir.path();
        claim(state, "r1", true, None).unwrap();
        fail_serve_claim(state, "r1", "flow-watchdog ended").unwrap();
        assert_eq!(state_of(&dir, "r1"), FAILED);

        claim(state, "r2", true, None).unwrap();
        claim(state, "r2", true, Some(7)).unwrap();
        fail_serve_claim(state, "r2", "flow-watchdog ended").unwrap();
        assert_eq!(state_of(&dir, "r2"), PUSHING);
    }

    #[test]
    fn a_push_error_keeps_no_url_login() {
        let line = "fatal: unable to access 'https://owner:ghp_secret@github.com/o/r.git/': 403";
        assert_eq!(
            super::error_line(line),
            "fatal: unable to access 'https://github.com/o/r.git/': 403"
        );
        assert_eq!(
            super::error_line("push to ssh://git@host:22/o/r failed"),
            "push to ssh://host:22/o/r failed"
        );
    }

    #[test]
    fn a_relayed_stderr_reads_past_a_byte_that_is_not_utf8_and_keeps_no_login() {
        let stderr: &[u8] = b"remote: caf\xe9 hook\n\nfatal: 'https://u:tok@h/o/r': 403\n";
        let mut out = Vec::new();

        let last = super::relay(stderr, &mut out).unwrap();

        assert_eq!(last.as_deref(), Some("fatal: 'https://h/o/r': 403"));
        assert_eq!(
            String::from_utf8(out).unwrap(),
            "remote: caf\u{fffd} hook\nfatal: 'https://h/o/r': 403\n"
        );
    }
}
