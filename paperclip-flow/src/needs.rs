use crate::{
    lock,
    runfile::{read_json, unix_secs, write_json},
};
use serde_json::{Value, json};
use std::{fs, io, path::Path};

pub fn append(state: &Path, issue_id: &str, run_id: &str, reason: &str) -> io::Result<()> {
    fs::create_dir_all(state)?;
    let _lock = lock::exclusive(&state.join("needs-you.lock"), None)?;
    let mut entries = list(state)?;
    if !entries.iter().any(|entry| {
        entry["issue_id"] == issue_id && entry["run_id"] == run_id && entry["reason"] == reason
    }) {
        entries.push(json!({
            "issue_id": issue_id,
            "run_id": run_id,
            "reason": reason,
            "at_unix_secs": unix_secs(),
        }));
        write_json(&state.join("needs-you.json"), &Value::Array(entries))?;
    }
    Ok(())
}

pub fn list(state: &Path) -> io::Result<Vec<Value>> {
    match read_json(&state.join("needs-you.json")) {
        Ok(Value::Array(entries)) => Ok(entries),
        Ok(_) => Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "needs-you state is not a JSON array",
        )),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}
