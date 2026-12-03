use crate::{
    INVALID_RUN_FILE, group::Member, invalid, lock, paperclip::path_id, read_json, write_json,
};
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
    time::{Instant, SystemTime, UNIX_EPOCH},
};

const ACTIVE_EXTENSION: &str = "json";
const SETTLED_EXTENSION: &str = "settled";
pub const STOP_CLAIMS_DIR: &str = "stop-claims";
pub(crate) const STOPPED_FILE: &str = "stopped.json";
pub const MIN_TREE_TASK_LIMIT: u64 = 1;
pub const MAX_TREE_TASK_LIMIT: u64 = 100;

pub mod field {
    pub const RUN_ID: &str = "run_id";
    pub const ISSUE_ID: &str = "issue_id";
    pub const AGENT_ID: &str = "agent_id";
    pub const API_URL: &str = "api_url";
    pub const WRAPPER_PID: &str = "wrapper_pid";
    pub const PGID: &str = "pgid";
    pub const LEADER_START: &str = "leader_start_unix_secs";
    pub const START: &str = "start_unix_secs";
    pub const DEADLINE: &str = "deadline_unix_secs";
    pub const WRAPPER_MARKER: &str = "wrapper_start_marker";
    pub const GROUP_MEMBERS: &str = "group_members";
    pub const MEMBER_PID: &str = "pid";
    pub const MEMBER_MARKER: &str = "start_marker";
    pub const ISSUE_KEY: &str = "issue_key";
    pub const ISSUE_TITLE: &str = "issue_title";
    pub const PARENT_ISSUE_ID: &str = "parent_issue_id";
    pub const PROJECT_ID: &str = "project_id";
    pub const REPO: &str = "repo";
    pub const BASE_BRANCH: &str = "base_branch";
    pub const BASE_COMMIT: &str = "base_commit";
    pub const WORKSPACE: &str = "workspace";
    pub const CMD_STARTED: &str = "cmd_started_unix_secs";
    pub const COST_USD: &str = "cost_usd";
    pub const PUBLISH_STARTED: &str = "publish_started_unix_secs";
    pub const SETTLED: &str = "settled";
    pub const PAPERCLIP_STATUS: &str = "paperclip_status";
    pub const WATCHDOG_CLEANUP_CAUSE: &str = "watchdog_cleanup_cause";
}

#[derive(Debug)]
pub struct RunFile {
    pub run_id: String,
    pub issue_id: String,
    pub agent_id: String,
    pub api_url: String,
    pub wrapper_pid: i32,
    pub pgid: i32,
    pub leader_start_unix_secs: u64,
    pub start_unix_secs: u64,
    pub deadline_unix_secs: u64,
    pub wrapper_start_marker: Option<u64>,
    pub group_members: Vec<Member>,
}

pub fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

pub fn write_watchdog_check(state: &Path, tick_secs: u64) -> io::Result<()> {
    fs::create_dir_all(state)?;
    write_json(
        &state.join("watchdog.json"),
        &json!({"last_check_unix_secs": unix_secs(), "tick_secs": tick_secs}),
    )
}

pub fn dir(state: &Path) -> PathBuf {
    state.join("runs")
}

pub fn path(state: &Path, run_id: &str) -> io::Result<PathBuf> {
    let run_id = path_id(run_id)?;
    Ok(dir(state).join(format!("{run_id}.{ACTIVE_EXTENSION}")))
}

pub fn is_active(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == ACTIVE_EXTENSION)
}

pub fn is_settled(path: &Path) -> bool {
    path.extension().is_some_and(|ext| ext == SETTLED_EXTENSION)
        && is_active(Path::new(path.file_stem().unwrap_or_default()))
}

pub fn settled(path: &Path) -> PathBuf {
    path.with_extension(format!("{ACTIVE_EXTENSION}.{SETTLED_EXTENSION}"))
}

pub fn invalid_path(path: &Path) -> PathBuf {
    path.with_extension(format!("{ACTIVE_EXTENSION}.invalid"))
}

pub fn lock_tree(state: &Path, parent_id: &str) -> io::Result<fs::File> {
    let parent_id = path_id(parent_id)?;
    lock::exclusive(
        &dir(state).join(format!("{parent_id}.tree.lock")),
        Instant::now() + lock::STATE_LOCK_WAIT,
    )
}

pub fn tree_run_issues(state: &Path, parent_id: &str) -> io::Result<HashSet<String>> {
    let mut active_paths = HashSet::new();
    for path in scan(state, true)? {
        let path = path?;
        if is_settled(&path) {
            active_paths.insert(path.with_extension(""));
        } else {
            active_paths.insert(path);
        }
    }

    let mut issue_ids = HashSet::new();
    for active in active_paths {
        let record = tree_run_record(&active)?;
        if record[field::PARENT_ISSUE_ID] == parent_id {
            let id = record[field::ISSUE_ID]
                .as_str()
                .ok_or_else(|| invalid(INVALID_RUN_FILE))?;
            issue_ids.insert(path_id(id)?.to_owned());
        }
    }
    Ok(issue_ids)
}

fn tree_run_record(active: &Path) -> io::Result<Value> {
    if let Some(record) = read_settled(active)? {
        return Ok(record);
    }
    if let Some(record) = read_record(active)? {
        return Ok(record);
    }
    // Settlement may have replaced the active file during the read.
    read_settled(active)?.ok_or_else(|| invalid(INVALID_RUN_FILE))
}

#[derive(Debug)]
pub struct Config {
    pub project_id: String,
    pub repo: String,
    pub base_branch: String,
    pub paperclip_web_url: String,
    pub tree_task_limit: u64,
    pub paperclip_api_url: Option<String>,
    pub company_id: Option<String>,
}

#[derive(Debug)]
pub struct InvalidConfig(&'static str);

impl std::fmt::Display for InvalidConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid flow configuration: {}", self.0)
    }
}

impl std::error::Error for InvalidConfig {}

fn invalid_config(field: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, InvalidConfig(field))
}

impl Config {
    pub fn read(state: &Path) -> io::Result<Self> {
        let value = read_json(&state.join("config.json"))?;
        let field = |name| {
            value[name]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| invalid_config(name))
        };

        let optional = |name| match value.get(name) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(invalid_config(name)),
        };

        let tree_task_limit = || {
            value["tree_task_limit"]
                .as_u64()
                .filter(|limit| (MIN_TREE_TASK_LIMIT..=MAX_TREE_TASK_LIMIT).contains(limit))
                .ok_or_else(|| invalid_config("tree_task_limit"))
        };

        Ok(Self {
            project_id: field("project_id")?,
            repo: field("repo")?,
            base_branch: field("base_branch")?,
            paperclip_web_url: field("paperclip_web_url")?,
            paperclip_api_url: optional("paperclip_api_url")?,
            company_id: optional("company_id")?,
            tree_task_limit: tree_task_limit()?,
        })
    }
}

pub(crate) struct StopFlag {
    pub(crate) at: u64,
    pub(crate) paused: bool,
}

impl StopFlag {
    pub(crate) fn read(state: &Path) -> io::Result<Option<Self>> {
        let Some(value) = read_record(&state.join(STOPPED_FILE))? else {
            return Ok(None);
        };
        let err = || invalid("invalid Flow stop flag");
        let at = value["at_unix_secs"].as_u64().ok_or_else(err)?;
        let paused = match value.get("paperclip_paused") {
            None => true,
            Some(value) => value.as_bool().ok_or_else(err)?,
        };
        Ok(Some(Self { at, paused }))
    }

    pub(crate) fn write(&self, state: &Path) -> io::Result<()> {
        write_json(&state.join(STOPPED_FILE), &self.to_json())
    }

    pub(crate) fn to_json(&self) -> Value {
        json!({"at_unix_secs": self.at, "paperclip_paused": self.paused})
    }
}

pub fn is_stopped(state: &Path) -> bool {
    match state.join(STOPPED_FILE).symlink_metadata() {
        Ok(_) => true,
        Err(error) => error.kind() != io::ErrorKind::NotFound,
    }
}

pub struct RunInfo {
    pub run_id: String,
    pub issue_id: Option<String>,
    pub agent_id: Option<String>,
    pub api_url: Option<String>,
    pub issue_key: Option<String>,
    pub issue_title: Option<String>,
    pub parent_issue_id: Option<String>,
    pub project_id: Option<String>,
    pub config: Option<Config>,
    pub start_unix_secs: u64,
}

impl RunInfo {
    pub fn record(&self, identity: Option<&RunFile>) -> Value {
        let mut data = run_record(
            identity,
            &self.run_id,
            self.issue_id.as_deref(),
            self.agent_id.as_deref(),
            self.api_url.as_deref(),
            self.start_unix_secs,
        );

        data[field::ISSUE_KEY] = json!(self.issue_key);
        data[field::ISSUE_TITLE] = json!(self.issue_title);
        data[field::PARENT_ISSUE_ID] = json!(self.parent_issue_id);
        data[field::PROJECT_ID] = json!(self.project_id);
        data[field::REPO] = json!(self.config.as_ref().map(|config| &config.repo));
        data[field::BASE_BRANCH] = json!(self.config.as_ref().map(|config| &config.base_branch));

        for key in [
            field::BASE_COMMIT,
            field::WORKSPACE,
            field::CMD_STARTED,
            field::COST_USD,
            field::PUBLISH_STARTED,
            field::SETTLED,
        ] {
            data[key] = Value::Null;
        }

        data
    }
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub enum Outcome {
    Done,
    Blocked,
    Stopped,
    NotStarted,
}

impl Outcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Stopped => "stopped",
            Self::NotStarted => "not_started",
        }
    }
}

pub struct Settlement {
    pub outcome: Outcome,
    pub cause: String,
    pub command_result: String,
    pub publish_result: Option<String>,
    pub exit_code: Option<i32>,
}

impl Settlement {
    pub fn new(outcome: Outcome, cause: impl Into<String>) -> Self {
        Self {
            outcome,
            cause: cause.into(),
            command_result: "not started".into(),
            publish_result: None,
            exit_code: None,
        }
    }

    pub fn apply_owner_stop(&mut self, during_publish: bool) {
        self.outcome = Outcome::Stopped;
        self.cause = "stopped by you".into();
        if during_publish {
            // A publisher can handle the stop signal and return exit 0.
            self.publish_result = Some("stopped during publish".into());
        }
    }

    pub fn to_json(&self) -> Value {
        json!({
            "outcome": self.outcome.as_str(),
            "cause": self.cause,
            "command_result": self.command_result,
            "publish_result": self.publish_result,
            "exit_code": self.exit_code,
            (field::PAPERCLIP_STATUS): null,
            "at_unix_secs": unix_secs(),
        })
    }
}

fn stop_claim_path(state: &Path, run_id: &str) -> io::Result<PathBuf> {
    Ok(state
        .join(STOP_CLAIMS_DIR)
        .join(format!("{}.json", path_id(run_id)?)))
}

pub(crate) fn stop_claimed(state: &Path, run_id: &str) -> io::Result<bool> {
    match read_record(&stop_claim_path(state, run_id)?)? {
        None => Ok(false),
        Some(value) if value["at_unix_secs"].is_u64() => Ok(true),
        Some(_) => Err(invalid("invalid Flow stop claim")),
    }
}

pub struct LockedRun {
    path: PathBuf,
    _lock: fs::File,
}

impl LockedRun {
    pub fn acquire(path: PathBuf) -> io::Result<Self> {
        Self::acquire_reporting_wait(path, || {})
    }

    pub fn acquire_reporting_wait(path: PathBuf, on_wait: impl FnOnce()) -> io::Result<Self> {
        let lock = lock::exclusive_reporting_wait(
            &path.with_extension("lock"),
            Instant::now() + lock::STATE_LOCK_WAIT,
            on_wait,
        )?;
        Ok(Self { path, _lock: lock })
    }

    pub fn active(&self) -> io::Result<Option<Value>> {
        read_record(&self.path)
    }

    pub fn verified_active(&self, state: &Path) -> io::Result<Option<(RunFile, Value)>> {
        let Some(record) = self.active()? else {
            return Ok(None);
        };
        let run = RunFile::from_json(&record)?;
        if path(state, &run.run_id)? != self.path {
            return Err(invalid(INVALID_RUN_FILE));
        }
        Ok(Some((run, record)))
    }

    pub fn settled(&self) -> io::Result<Option<Value>> {
        read_settled(&self.path)
    }

    pub fn stop_claimed(&self, state: &Path, run_id: &str) -> io::Result<bool> {
        stop_claimed(state, run_id)
    }

    /// Record a stop claim if none exists; return whether it already existed.
    pub fn claim_stop(&self, state: &Path, run_id: &str) -> io::Result<bool> {
        if self.stop_claimed(state, run_id)? {
            return Ok(true);
        }
        fs::create_dir_all(state.join(STOP_CLAIMS_DIR))?;
        write_json(
            &stop_claim_path(state, run_id)?,
            &json!({"at_unix_secs": unix_secs()}),
        )?;
        Ok(false)
    }

    pub fn owner_stop_claimed(
        &self,
        program: &str,
        state: &Path,
        run_id: &str,
        reported: &mut bool,
    ) -> bool {
        match self.stop_claimed(state, run_id) {
            Ok(claimed) => claimed,
            Err(error) => {
                if !std::mem::replace(reported, true) {
                    eprintln!(
                        "{program}: could not read owner stop claim ({})",
                        error.kind()
                    );
                }
                false
            }
        }
    }

    pub fn write_active(&self, record: &Value) -> io::Result<()> {
        write_json(&self.path, record)
    }

    pub fn write_settled(&self, record: &Value) -> io::Result<()> {
        let path = settled(&self.path);
        if let Some(fields) = record.as_object()
            && fields.contains_key(field::WATCHDOG_CLEANUP_CAUSE)
        {
            let mut fields = fields.clone();
            fields.remove(field::WATCHDOG_CLEANUP_CAUSE);
            return write_json(&path, &Value::Object(fields));
        }
        write_json(&path, record)
    }

    pub fn move_to_settled(&self, record: &Value) -> io::Result<()> {
        self.write_settled(record)?;
        self.remove_active()
    }

    pub fn remove_active(&self) -> io::Result<()> {
        match fs::remove_file(&self.path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            result => result,
        }
    }
}

pub(crate) fn read_record(path: &Path) -> io::Result<Option<Value>> {
    match read_json(path) {
        Ok(value) if value.is_object() => Ok(Some(value)),
        Ok(_) => Err(invalid(INVALID_RUN_FILE)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
            Ok(_) => Err(invalid(INVALID_RUN_FILE)),
        },
        Err(error) => Err(error),
    }
}

/// Scan the run files. A missing runs directory is empty. Entry errors remain visible
/// so the watchdog can still inspect the other files before reporting an error.
pub fn scan(
    state: &Path,
    include_settled: bool,
) -> io::Result<impl Iterator<Item = io::Result<PathBuf>>> {
    let entries = match fs::read_dir(dir(state)) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(error) => return Err(error),
    };

    Ok(entries
        .into_iter()
        .flatten()
        .filter_map(move |entry| run_path(entry, include_settled).transpose()))
}

fn run_path(entry: io::Result<fs::DirEntry>, include_settled: bool) -> io::Result<Option<PathBuf>> {
    let entry = entry?;
    let path = entry.path();
    if (is_active(&path) || include_settled && is_settled(&path)) && entry.file_type()?.is_file() {
        return Ok(Some(path));
    }
    Ok(None)
}

pub(crate) fn later_cmd_start(state: &Path, issue_id: &str, older_run_id: &str) -> Option<String> {
    if issue_id.is_empty() {
        return None;
    }
    let older_path = path(state, older_run_id).ok()?;
    let older = canonical_record(&older_path)?;
    if older[field::RUN_ID] != older_run_id || older[field::ISSUE_ID] != issue_id {
        return None;
    }
    let older_started = older[field::CMD_STARTED]
        .as_u64()
        .or_else(|| older[field::START].as_u64())?;

    // Only a strictly later saved CMD start proves the order. Equal seconds are ambiguous.
    let candidates = scan(state, true)
        .ok()?
        .filter_map(Result::ok)
        .filter_map(|file| {
            let active = if is_settled(&file) {
                file.with_extension("")
            } else {
                file
            };
            let record = canonical_record(&active)?;
            let candidate = record[field::RUN_ID].as_str()?;
            let start = record[field::CMD_STARTED].as_u64()?;

            (candidate != older_run_id
                && start > older_started
                && record[field::ISSUE_ID] == issue_id
                && path(state, candidate).ok()? == active)
                .then(|| (start, candidate.to_owned()))
        });

    candidates.min().map(|(_, run_id)| run_id)
}

#[derive(PartialEq)]
pub(crate) enum SourceStop {
    Unclaimed,
    Pending,
    Settled,
}

pub(crate) fn source_stop(state: &Path, run_id: &str) -> io::Result<SourceStop> {
    if !stop_claimed(state, run_id)? {
        return Ok(SourceStop::Unclaimed);
    }

    let path = path(state, run_id)?;
    let settled = read_settled(&path)?;
    if settled
        .as_ref()
        .is_some_and(|record| record[field::RUN_ID] == run_id)
    {
        Ok(SourceStop::Settled)
    } else {
        Ok(SourceStop::Pending)
    }
}

pub fn read_settled(active: &Path) -> io::Result<Option<Value>> {
    let record = read_record(&settled(active))?;
    if record
        .as_ref()
        .is_some_and(|value| !value[field::SETTLED].is_object())
    {
        return Err(invalid(INVALID_RUN_FILE));
    }
    Ok(record)
}

fn canonical_record(active: &Path) -> Option<Value> {
    match read_settled(active).ok()? {
        Some(record) => Some(record),
        None => read_record(active).ok()?,
    }
}

impl RunFile {
    pub fn write(&self, state: &Path) -> io::Result<PathBuf> {
        let path = path(state, &self.run_id)?;
        fs::create_dir_all(dir(state))?;
        write_json(&path, &self.to_json())?;
        Ok(path)
    }

    fn to_json(&self) -> Value {
        run_record(
            Some(self),
            &self.run_id,
            Some(&self.issue_id),
            Some(&self.agent_id),
            Some(&self.api_url),
            self.start_unix_secs,
        )
    }

    pub fn members_json(&self) -> Value {
        Value::Array(self.group_members.iter().map(|member| {
            json!({(field::MEMBER_PID): member.pid, (field::MEMBER_MARKER): member.start_marker})
        }).collect())
    }

    pub fn read(path: &Path) -> io::Result<Self> {
        Self::from_json(&read_json(path)?)
    }

    pub fn from_json(data: &Value) -> io::Result<Self> {
        let invalid_field = || invalid(INVALID_RUN_FILE);
        let string = |name| {
            data[name]
                .as_str()
                .map(str::to_owned)
                .ok_or_else(invalid_field)
        };
        let integer = |name| data[name].as_u64().ok_or_else(invalid_field);

        let mut group_members = Vec::new();
        if let Some(members) = data.get(field::GROUP_MEMBERS) {
            for member in members.as_array().ok_or_else(invalid_field)? {
                let pid = read_pid(&member[field::MEMBER_PID])?;
                let start_marker = member[field::MEMBER_MARKER]
                    .as_u64()
                    .ok_or_else(invalid_field)?;
                group_members.push(Member { pid, start_marker });
            }
        }

        let run_id = string(field::RUN_ID)?;
        path_id(&run_id)?;

        Ok(Self {
            run_id,
            issue_id: string(field::ISSUE_ID)?,
            agent_id: string(field::AGENT_ID)?,
            api_url: string(field::API_URL)?,
            wrapper_pid: read_pid(&data[field::WRAPPER_PID])?,
            pgid: read_pid(&data[field::PGID])?,
            leader_start_unix_secs: integer(field::LEADER_START)?,
            start_unix_secs: integer(field::START)?,
            deadline_unix_secs: integer(field::DEADLINE)?,
            wrapper_start_marker: data[field::WRAPPER_MARKER].as_u64(),
            group_members,
        })
    }
}

fn run_record(
    identity: Option<&RunFile>,
    run_id: &str,
    issue_id: Option<&str>,
    agent_id: Option<&str>,
    api_url: Option<&str>,
    start: u64,
) -> Value {
    json!({
        (field::RUN_ID): run_id,
        (field::ISSUE_ID): issue_id,
        (field::AGENT_ID): agent_id,
        (field::API_URL): api_url,
        (field::WRAPPER_PID): identity.map(|run| run.wrapper_pid),
        (field::PGID): identity.map(|run| run.pgid),
        (field::LEADER_START): identity.map(|run| run.leader_start_unix_secs),
        (field::START): start,
        (field::DEADLINE): identity.map(|run| run.deadline_unix_secs),
        (field::WRAPPER_MARKER): identity.and_then(|run| run.wrapper_start_marker),
        (field::GROUP_MEMBERS): identity.map(RunFile::members_json),
    })
}

fn read_pid(value: &Value) -> io::Result<i32> {
    value
        .as_i64()
        .and_then(|pid| i32::try_from(pid).ok())
        .ok_or_else(|| invalid(INVALID_RUN_FILE))
}
