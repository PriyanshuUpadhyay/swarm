use std::{
    io,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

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
}

pub fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

impl RunFile {
    pub fn write(&self, _state: &Path) -> io::Result<PathBuf> {
        Err(io::Error::other("not implemented"))
    }

    pub fn read(_path: &Path) -> io::Result<Self> {
        Err(io::Error::other("not implemented"))
    }
}
