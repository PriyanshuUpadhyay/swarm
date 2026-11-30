use serde_json::Value;
use std::{io, path::Path};

pub fn append(_state: &Path, _issue_id: &str, _run_id: &str, _reason: &str) -> io::Result<()> {
    Err(io::Error::other("not implemented"))
}

pub fn list(_state: &Path) -> io::Result<Vec<Value>> {
    Err(io::Error::other("not implemented"))
}
