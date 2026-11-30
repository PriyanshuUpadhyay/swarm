use crate::{group::Member, paperclip::path_id};
use serde_json::{Value, json};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{SystemTime, UNIX_EPOCH},
};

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

pub fn dir(state: &Path) -> PathBuf {
    state.join("runs")
}

pub fn path(state: &Path, run_id: &str) -> io::Result<PathBuf> {
    let run_id = path_id(run_id)?;
    Ok(dir(state).join(format!("{run_id}.json")))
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
                    "pid": member.pid, "start_marker": member.start_marker,
                })
            })
            .collect();

        let data = json!({
            "run_id": self.run_id,
            "issue_id": self.issue_id,
            "agent_id": self.agent_id,
            "api_url": self.api_url,
            "wrapper_pid": self.wrapper_pid,
            "pgid": self.pgid,
            "leader_start_unix_secs": self.leader_start_unix_secs,
            "start_unix_secs": self.start_unix_secs,
            "deadline_unix_secs": self.deadline_unix_secs,
            "wrapper_start_marker": self.wrapper_start_marker,
            "group_members": group_members,
        });

        write_json(&path, &data)?;
        Ok(path)
    }

    pub fn read(path: &Path) -> io::Result<Self> {
        let data = read_json(path)?;
        let string = |name| data[name].as_str().map(str::to_owned).ok_or_else(invalid);
        let integer = |name| data[name].as_u64().ok_or_else(invalid);
        let pid = |name| {
            data[name]
                .as_i64()
                .and_then(|pid| i32::try_from(pid).ok())
                .ok_or_else(invalid)
        };

        let mut group_members = Vec::new();
        if let Some(members) = data.get("group_members") {
            for member in members.as_array().ok_or_else(invalid)? {
                let pid = member["pid"]
                    .as_i64()
                    .and_then(|pid| i32::try_from(pid).ok())
                    .ok_or_else(invalid)?;
                let start_marker = member["start_marker"].as_u64().ok_or_else(invalid)?;
                group_members.push(Member { pid, start_marker });
            }
        }

        let run_id = string("run_id")?;
        path_id(&run_id)?;

        Ok(Self {
            run_id,
            issue_id: string("issue_id")?,
            agent_id: string("agent_id")?,
            api_url: string("api_url")?,
            wrapper_pid: pid("wrapper_pid")?,
            pgid: pid("pgid")?,
            leader_start_unix_secs: integer("leader_start_unix_secs")?,
            start_unix_secs: integer("start_unix_secs")?,
            deadline_unix_secs: integer("deadline_unix_secs")?,
            wrapper_start_marker: data["wrapper_start_marker"].as_u64(),
            group_members,
        })
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid flow run file")
}

pub(crate) fn read_json(path: &Path) -> io::Result<Value> {
    let file = fs::File::open(path)?;
    let value = serde_json::from_reader(file)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "invalid flow state JSON"))?;
    Ok(value)
}

pub(crate) fn write_json(path: &Path, value: &Value) -> io::Result<()> {
    static SERIAL: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(invalid)?;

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
