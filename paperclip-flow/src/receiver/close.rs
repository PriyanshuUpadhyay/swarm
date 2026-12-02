use super::{Action, Event};
use crate::{invalid, lock, needs, paperclip::path_id, read_json, runfile};
use serde_json::Value;
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use tokio::time::Instant;

#[cfg(test)]
mod tests;

pub(super) fn note(state: &Path, issue: &str, event: &Event, deadline: Instant) -> io::Result<()> {
    let cause = match event.action {
        Some(Action::Closed) => "Source item closed",
        Some(Action::Canceled) => "Source item canceled",
        Some(Action::LabelRemoved) => "Source item lost its trigger label",
        _ => return Ok(()),
    };

    let runs = match fs::read_dir(runfile::dir(state)) {
        Ok(runs) => runs,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };

    let mut newest: Option<(u64, PathBuf)> = None;
    for path in runs {
        let path = path?.path();
        if !runfile::is_active(&path) {
            continue;
        }
        if let Some((start, _)) = working_run(&path, issue)?
            && newest
                .as_ref()
                .is_none_or(|(time, old)| (start, &path) > (*time, old))
        {
            newest = Some((start, path));
        }
    }

    let Some((_, path)) = newest else {
        return Ok(());
    };

    let _run_lock = lock::exclusive(&path.with_extension("lock"), deadline.into_std())?;
    if let Some((_, record)) = working_run(&path, issue)? {
        let run_id = record["run_id"]
            .as_str()
            .and_then(|id| path_id(id).ok())
            .filter(|id| path.file_stem().and_then(|name| name.to_str()) == Some(*id))
            .ok_or_else(|| invalid("working run ID does not match its file"))?;
        let mut entry =
            needs::Entry::new(issue, run_id, "source_closed", cause, event.at_unix_secs);
        entry.issue_key = record["issue_key"].as_str().map(str::to_owned);
        needs::upsert_until(state, entry, deadline.into_std())?;
    }
    Ok(())
}

fn working_run(path: &Path, issue: &str) -> io::Result<Option<(u64, Value)>> {
    if runfile::settled(path).try_exists()? {
        return Ok(None);
    }

    let record = match read_json(path) {
        Ok(record) => record,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };

    if record["issue_id"].as_str() == Some(issue)
        && record.get("settled").is_some_and(Value::is_null)
    {
        Ok(record["cmd_started_unix_secs"]
            .as_u64()
            .map(|start| (start, record)))
    } else {
        Ok(None)
    }
}
