use crate::{INVALID_RUN_FILE, group::Member, invalid, paperclip::path_id, read_json, write_json};
use serde_json::{Value, json};
use std::{
    fs, io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

const ACTIVE_EXTENSION: &str = "json";
const SETTLED_EXTENSION: &str = "settled";

mod field {
    pub(super) const RUN_ID: &str = "run_id";
    pub(super) const ISSUE_ID: &str = "issue_id";
    pub(super) const AGENT_ID: &str = "agent_id";
    pub(super) const API_URL: &str = "api_url";
    pub(super) const WRAPPER_PID: &str = "wrapper_pid";
    pub(super) const PGID: &str = "pgid";
    pub(super) const LEADER_START: &str = "leader_start_unix_secs";
    pub(super) const START: &str = "start_unix_secs";
    pub(super) const DEADLINE: &str = "deadline_unix_secs";
    pub(super) const WRAPPER_MARKER: &str = "wrapper_start_marker";
    pub(super) const GROUP_MEMBERS: &str = "group_members";
    pub(super) const MEMBER_PID: &str = "pid";
    pub(super) const MEMBER_MARKER: &str = "start_marker";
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

impl RunFile {
    pub fn write(&self, state: &Path) -> io::Result<PathBuf> {
        let path = path(state, &self.run_id)?;
        fs::create_dir_all(dir(state))?;

        let group_members: Vec<_> = self
            .group_members
            .iter()
            .map(|member| {
                json!({
                    (field::MEMBER_PID): member.pid,
                    (field::MEMBER_MARKER): member.start_marker,
                })
            })
            .collect();

        let data = json!({
            (field::RUN_ID): self.run_id,
            (field::ISSUE_ID): self.issue_id,
            (field::AGENT_ID): self.agent_id,
            (field::API_URL): self.api_url,
            (field::WRAPPER_PID): self.wrapper_pid,
            (field::PGID): self.pgid,
            (field::LEADER_START): self.leader_start_unix_secs,
            (field::START): self.start_unix_secs,
            (field::DEADLINE): self.deadline_unix_secs,
            (field::WRAPPER_MARKER): self.wrapper_start_marker,
            (field::GROUP_MEMBERS): group_members,
        });

        write_json(&path, &data)?;
        Ok(path)
    }

    pub fn read(path: &Path) -> io::Result<Self> {
        let data = read_json(path)?;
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

fn read_pid(value: &Value) -> io::Result<i32> {
    value
        .as_i64()
        .and_then(|pid| i32::try_from(pid).ok())
        .ok_or_else(|| invalid(INVALID_RUN_FILE))
}
