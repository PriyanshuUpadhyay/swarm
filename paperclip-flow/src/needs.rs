use crate::{
    invalid,
    lock::{self, STATE_LOCK_WAIT},
    read_json,
    runfile::{Settlement, SourceStop, later_cmd_start, source_stop, unix_secs},
    write_json,
};
use serde_json::{Map, Value, json};
use std::{fmt, fs, io, path::Path, time::Instant};

const LOCK_FILE: &str = "needs-you.lock";
pub const ENTRY_FILE: &str = "needs-you.json";
pub const RUN_ID: &str = "run_id";
pub const PROCESSES_MAY_REMAIN: &str = "processes_may_remain";
pub const RUN_FILE_UNREADABLE: &str = "run_file_unreadable";
/// A run folder that flow-watchdog keeps because sudo or the agent side did not take its sweep or
/// removal; `issue_id` is empty.
pub const RUN_FOLDER_KEPT: &str = "run_folder_kept";
pub const TREE_LIMIT: &str = "tree_limit";
pub const TREE_DEPTH_CAUSE: &str = "task is a child of a child";
pub const WAKE_UNKNOWN: &str = "wake_unknown";
pub const SOURCE_CLOSED: &str = "source_closed";
pub const NO_BOUNDARY: &str = "no_boundary";
pub const NO_ACCOUNT: &str = "no_account";
/// A run whose commits change CI files: flow-wrap pushed nothing (owner decision m15).
pub const CI_CHANGE: &str = "ci_change";
/// A run whose work folder has no remote: its work waits in the trusted clone.
pub const NO_REMOTE: &str = "no_remote";
/// A run whose remote the owner's GitHub login cannot push to, or whose access check failed:
/// flow-wrap pushed nothing, and an approval pushes to the owner's fork (owner decision m16).
pub const NEEDS_FORK: &str = "needs_fork";
/// The kinds whose push the owner approves or refuses with flow-watchdog.
pub const HELD_PUSH: [&str; 3] = [CI_CHANGE, NO_REMOTE, NEEDS_FORK];
/// A Paperclip tool call that waits for the owner's approval; `run_id` is `ask:<request id>`.
pub const ASK_FIRST: &str = "ask_first";
pub const ASK_PREFIX: &str = "ask:";
/// The kinds of a settled run that "Start again" offers (Decision 5 A), and `no_account`: such a
/// run's home is gone, as every settled run's is, so the task starts again fresh (owner decision
/// m25, Phase 1b).
pub const RESTARTABLE: [&str; 4] = ["stopped", "wrapper_gone", "failed", NO_ACCOUNT];
pub const RESTARTED_ISSUE_ID: &str = "restarted_issue_id";
pub const RESTARTED_ISSUE_KEY: &str = "restarted_issue_key";

pub(crate) fn entry_id(run_id: &str, kind: &str) -> String {
    format!("{run_id}:{kind}")
}

pub(crate) fn entry_run_id<'a>(id: &'a str, kind: &str) -> Option<&'a str> {
    let (run, tail) = id.rsplit_once(':')?;
    (tail == kind).then_some(run)
}

#[derive(Debug)]
pub struct Entry {
    pub id: String,
    pub kind: String,
    pub issue_id: String,
    pub run_id: String,
    pub issue_key: Option<String>,
    pub cause: String,
    pub command_result: Option<String>,
    pub exit_code: Option<i64>,
    pub at_unix_secs: u64,
    pub handled_unix_secs: Option<u64>,
    pub newer_run_id: Option<String>,
    extra: Map<String, Value>,
}

impl Entry {
    pub fn new(issue_id: &str, run_id: &str, kind: &str, cause: &str, at_unix_secs: u64) -> Self {
        Self {
            id: entry_id(run_id, kind),
            kind: kind.into(),
            issue_id: issue_id.into(),
            run_id: run_id.into(),
            issue_key: None,
            cause: cause.into(),
            command_result: None,
            exit_code: None,
            at_unix_secs,
            handled_unix_secs: None,
            newer_run_id: None,
            extra: Map::new(),
        }
    }

    pub(crate) fn is_wake_unknown(&self) -> bool {
        self.kind == WAKE_UNKNOWN
    }

    pub fn is_open(&self) -> bool {
        self.handled_unix_secs.is_none() && self.newer_run_id.is_none()
    }

    fn can_link_newer(&self) -> bool {
        let kind = self.kind.as_str();
        self.newer_run_id.is_none()
            && !matches!(
                kind,
                PROCESSES_MAY_REMAIN | RUN_FILE_UNREADABLE | RUN_FOLDER_KEPT | ASK_FIRST
            )
            && !HELD_PUSH.contains(&kind)
    }

    /// A field of a later version that this struct does not name, such as
    /// `restarted_issue_key`.
    pub fn extra(&self, key: &str) -> Option<&Value> {
        self.extra.get(key)
    }

    fn validate(&self) -> io::Result<()> {
        if self.id != entry_id(&self.run_id, &self.kind) {
            return Err(invalid("invalid needs-you entry ID"));
        }
        Ok(())
    }
}

pub(crate) fn take<T>(
    fields: &mut Map<String, Value>,
    key: &str,
    parse: impl FnOnce(Value) -> Option<T>,
) -> io::Result<T> {
    fields.remove(key).and_then(parse).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid JSON field: {key}"),
        )
    })
}

pub(crate) fn nullable<T>(
    parse: impl FnOnce(Value) -> Option<T>,
) -> impl FnOnce(Value) -> Option<Option<T>> {
    move |value| {
        if value.is_null() {
            Some(None)
        } else {
            parse(value).map(Some)
        }
    }
}

pub(crate) fn string(value: Value) -> Option<String> {
    match value {
        Value::String(value) => Some(value),
        _ => None,
    }
}

pub(crate) fn json_object(value: Value) -> Option<Map<String, Value>> {
    match value {
        Value::Object(fields) => Some(fields),
        _ => None,
    }
}

impl TryFrom<Value> for Entry {
    type Error = io::Error;

    fn try_from(value: Value) -> io::Result<Self> {
        let mut fields =
            json_object(value).ok_or_else(|| invalid("needs-you entry is not a JSON object"))?;

        let entry = Self {
            id: take(&mut fields, "id", string)?,
            kind: take(&mut fields, "kind", string)?,
            issue_id: take(&mut fields, "issue_id", string)?,
            run_id: take(&mut fields, RUN_ID, string)?,
            issue_key: take(&mut fields, "issue_key", nullable(string))?,
            cause: take(&mut fields, "cause", string)?,
            command_result: take(&mut fields, "command_result", nullable(string))?,
            exit_code: take(&mut fields, "exit_code", nullable(|v| v.as_i64()))?,
            at_unix_secs: take(&mut fields, "at_unix_secs", |v| v.as_u64())?,
            handled_unix_secs: take(&mut fields, "handled_unix_secs", nullable(|v| v.as_u64()))?,
            newer_run_id: take(&mut fields, "newer_run_id", nullable(string))?,
            extra: fields,
        };

        entry.validate()?;
        Ok(entry)
    }
}

impl From<Entry> for Value {
    fn from(entry: Entry) -> Self {
        let mut fields = entry.extra;
        fields.extend([
            ("id".into(), json!(entry.id)),
            ("kind".into(), json!(entry.kind)),
            ("issue_id".into(), json!(entry.issue_id)),
            (RUN_ID.into(), json!(entry.run_id)),
            ("issue_key".into(), json!(entry.issue_key)),
            ("cause".into(), json!(entry.cause)),
            ("command_result".into(), json!(entry.command_result)),
            ("exit_code".into(), json!(entry.exit_code)),
            ("at_unix_secs".into(), json!(entry.at_unix_secs)),
            ("handled_unix_secs".into(), json!(entry.handled_unix_secs)),
            ("newer_run_id".into(), json!(entry.newer_run_id)),
        ]);
        Value::Object(fields)
    }
}

pub fn upsert(state: &Path, entry: Entry) -> io::Result<bool> {
    upsert_until(state, entry, Instant::now() + STATE_LOCK_WAIT)
}

pub(crate) fn upsert_until(state: &Path, entry: Entry, deadline: Instant) -> io::Result<bool> {
    upsert_all(state, vec![entry], deadline).map(|added| added > 0)
}

/// Add each entry whose ID is new, under one lock and with one write; the count of entries added.
pub(crate) fn upsert_all(state: &Path, new: Vec<Entry>, deadline: Instant) -> io::Result<usize> {
    if new.is_empty() {
        return Ok(0);
    }
    for entry in &new {
        entry.validate()?;
    }

    let _lock = lock_state(state, deadline)?;
    let mut entries = read_entries(state)?;
    let before = entries.len();
    for mut entry in new {
        if entries.iter().any(|old| old.id == entry.id) {
            continue;
        }
        if entry.can_link_newer() {
            entry.newer_run_id = later_cmd_start(state, &entry.issue_id, &entry.run_id);
        }
        entries.push(entry);
    }

    let added = entries.len() - before;
    if added > 0 {
        write_entries(state, entries)?;
    }
    Ok(added)
}

#[derive(Debug)]
pub enum HandledError {
    NotFound,
    Superseded,
    WakeUnknown,
    StopClaimed,
    LockTimeout,
    Io(io::Error),
}

impl fmt::Display for HandledError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("needs-you entry not found"),
            Self::Superseded => f.write_str("a newer run supersedes this entry"),
            Self::WakeUnknown => f.write_str("only Resolve closes an unknown wake"),
            Self::StopClaimed => f.write_str("a stop is already claimed for this run"),
            Self::LockTimeout => f.write_str("needs-you lock timed out"),
            Self::Io(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for HandledError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

pub fn set_handled(state: &Path, id: &str, handled: bool, now: u64) -> Result<(), HandledError> {
    let _lock = lock_state(state, Instant::now() + STATE_LOCK_WAIT).map_err(|error| {
        if error.kind() == io::ErrorKind::TimedOut {
            HandledError::LockTimeout
        } else {
            HandledError::Io(error)
        }
    })?;

    let mut entries = read_entries(state).map_err(HandledError::Io)?;
    let entry = entries
        .iter_mut()
        .find(|entry| entry.id == id)
        .ok_or(HandledError::NotFound)?;

    if entry.is_wake_unknown() {
        return Err(HandledError::WakeUnknown);
    }
    if !handled && entry.newer_run_id.is_some() {
        return Err(HandledError::Superseded);
    }

    if handled
        && entry.is_open()
        && entry.kind == SOURCE_CLOSED
        && source_stop(state, &entry.run_id).map_err(HandledError::Io)? == SourceStop::Pending
    {
        return Err(HandledError::StopClaimed);
    }

    if handled != entry.handled_unix_secs.is_some() {
        entry.handled_unix_secs = handled.then_some(now);
        write_entries(state, entries).map_err(HandledError::Io)?;
    }
    Ok(())
}

/// The ID of the open entry of `run_id` whose push waits for the owner.
pub fn held_push(state: &Path, run_id: &str) -> io::Result<Option<String>> {
    Ok(read_entries(state)?
        .into_iter()
        .find(|entry| {
            entry.run_id == run_id && HELD_PUSH.contains(&entry.kind.as_str()) && entry.is_open()
        })
        .map(|entry| entry.id))
}

/// Change the entry `id` with `change` under the Needs-you lock, if it is open. Returns whether
/// an open entry was found; `change` returns whether to write.
pub(crate) fn update_open(
    state: &Path,
    id: &str,
    deadline: Instant,
    change: impl FnOnce(&mut Entry, &mut Map<String, Value>) -> bool,
) -> io::Result<bool> {
    let _lock = lock_state(state, deadline)?;
    let mut entries = read_entries(state)?;
    let Some(entry) = entries
        .iter_mut()
        .find(|entry| entry.id == id && entry.is_open())
    else {
        return Ok(false);
    };
    let mut extra = std::mem::take(&mut entry.extra);
    let write = change(entry, &mut extra);
    entry.extra = extra;
    if write {
        write_entries(state, entries)?;
    }
    Ok(true)
}

pub(crate) fn has_open_wake(state: &Path, id: &str) -> io::Result<bool> {
    Ok(read_entries(state)?
        .iter()
        .any(|entry| entry.id == id && entry.is_wake_unknown() && entry.is_open()))
}

#[cfg(feature = "receiver")]
pub(crate) fn complete_wakes(
    state: &Path,
    ids: &std::collections::HashSet<String>,
    deadline: Instant,
) -> io::Result<()> {
    if ids.is_empty() {
        return Ok(());
    }

    let _lock = lock_state(state, deadline)?;
    let mut entries = read_entries(state)?;
    let handled = unix_secs();
    let mut changed = false;
    for entry in &mut entries {
        if entry.is_wake_unknown() && ids.contains(&entry.id) && entry.handled_unix_secs.is_none() {
            entry.handled_unix_secs = Some(handled);
            changed = true;
        }
    }

    if changed {
        write_entries(state, entries)?;
    }
    Ok(())
}

pub(crate) fn answer_source_closed(
    state: &Path,
    run_id: &str,
    claim: impl FnOnce() -> io::Result<bool>,
    stop: impl FnOnce(bool) -> bool,
) -> io::Result<Option<bool>> {
    let (id, already_claimed) = {
        let _lock = lock_state(state, Instant::now() + STATE_LOCK_WAIT)?;
        let entries = read_entries(state)?;
        let Some(entry) = entries
            .into_iter()
            .find(|entry| entry.run_id == run_id && entry.kind == SOURCE_CLOSED && entry.is_open())
        else {
            return Ok(None);
        };

        // Serialize the claim with Keep working. Do not hold the Needs-you lock during signaling.
        (entry.id, claim()?)
    };

    if !stop(already_claimed) {
        return Ok(Some(false));
    }

    let _lock = lock_state(state, Instant::now() + STATE_LOCK_WAIT)?;
    let mut entries = read_entries(state)?;
    if let Some(entry) = entries
        .iter_mut()
        .find(|entry| entry.id == id && entry.is_open())
    {
        entry.handled_unix_secs = Some(unix_secs());
        write_entries(state, entries)?;
    }
    Ok(Some(true))
}

pub fn link_newer(state: &Path, issue_id: &str, run_id: &str) -> io::Result<usize> {
    if issue_id.is_empty() {
        return Ok(0);
    }
    let _lock = lock_state(state, Instant::now() + STATE_LOCK_WAIT)?;
    let mut entries = read_entries(state)?;
    let mut linked = 0;
    for entry in &mut entries {
        if entry.issue_id == issue_id && entry.run_id != run_id && entry.can_link_newer() {
            entry.newer_run_id = Some(run_id.to_owned());
            linked += 1;
        }
    }
    if linked != 0 {
        write_entries(state, entries)?;
    }
    Ok(linked)
}

pub fn append_or_report(program: &str, state: &Path, entry: Entry) -> io::Result<bool> {
    let result = upsert(state, entry);
    if let Err(error) = &result {
        eprintln!(
            "{program}: could not write needs-you entry ({})",
            error.kind()
        );
    }
    result
}

pub fn settlement_entry(
    (issue_id, run_id, issue_key): (&str, &str, Option<&str>),
    kind: &str,
    cause: &str,
    result: &Settlement,
) -> Entry {
    let mut entry = Entry::new(issue_id, run_id, kind, cause, unix_secs());
    entry.issue_key = issue_key.map(str::to_owned);
    entry.command_result = Some(result.command_result.clone());
    entry.exit_code = result.exit_code.map(i64::from);
    entry
}

pub(crate) fn lock_state(state: &Path, deadline: Instant) -> io::Result<fs::File> {
    fs::create_dir_all(state)?;
    lock::exclusive(&state.join(LOCK_FILE), deadline)
}

pub(crate) fn read_entries(state: &Path) -> io::Result<Vec<Entry>> {
    list(state)?.into_iter().map(Entry::try_from).collect()
}

fn write_entries(state: &Path, entries: Vec<Entry>) -> io::Result<()> {
    write_json(
        &state.join(ENTRY_FILE),
        &Value::Array(entries.into_iter().map(Value::from).collect()),
    )
}

pub fn list(state: &Path) -> io::Result<Vec<Value>> {
    match read_json(&state.join(ENTRY_FILE)) {
        Ok(Value::Array(entries)) => Ok(entries),
        Ok(_) => Err(invalid("needs-you state is not a JSON array")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_closure_does_not_hold_needs_lock_while_stopping() {
        let scratch = crate::test_support::TempDir::new();
        let state = scratch.path();
        upsert(
            state,
            Entry::new("issue", "run", SOURCE_CLOSED, "closed", 1),
        )
        .unwrap();

        assert_eq!(
            answer_source_closed(
                state,
                "run",
                || Ok(false),
                |_| {
                    let lock = std::fs::File::options()
                        .read(true)
                        .write(true)
                        .open(state.join("needs-you.lock"))
                        .unwrap();

                    assert!(
                        lock.try_lock().is_ok(),
                        "Needs-you is locked while stopping"
                    );
                    false
                }
            )
            .unwrap(),
            Some(false),
        );
    }

    #[cfg(feature = "receiver")]
    #[test]
    fn complete_wakes_closes_the_batch_without_changing_other_entries() {
        let scratch = crate::test_support::TempDir::new();
        let state = scratch.path();
        for delivery in ["linear:a", "linear:b", "linear:c"] {
            upsert(
                state,
                Entry::new("", delivery, WAKE_UNKNOWN, "unconfirmed", 1),
            )
            .unwrap();
        }

        let batch = ["linear:a", "linear:b"].map(|delivery| entry_id(delivery, WAKE_UNKNOWN));
        let ids = batch.into_iter().collect();
        complete_wakes(state, &ids, Instant::now() + STATE_LOCK_WAIT).unwrap();

        let entries = read_entries(state).unwrap();
        assert_eq!(entries.iter().filter(|entry| !entry.is_open()).count(), 2);
        assert!(
            entries
                .iter()
                .any(|entry| entry.run_id == "linear:c" && entry.is_open())
        );
    }
}
