use super::{Action, Event};
use crate::{
    INVALID_RUN_FILE, invalid, lock, needs,
    runfile::{self, RunFile, field},
};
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
        let run = RunFile::from_json(&record)?;
        if runfile::path(state, &run.run_id)? != path {
            return Err(invalid(INVALID_RUN_FILE));
        }

        let mut entry = needs::Entry::new(
            &run.issue_id,
            &run.run_id,
            needs::SOURCE_CLOSED,
            cause,
            event.at_unix_secs,
        );
        entry.issue_key = record[field::ISSUE_KEY].as_str().map(str::to_owned);
        needs::upsert_until(state, entry, deadline.into_std())?;
    }
    Ok(())
}

fn working_run(path: &Path, issue: &str) -> io::Result<Option<(u64, Value)>> {
    if runfile::settled(path).try_exists()? {
        return Ok(None);
    }

    let Some(record) = runfile::read_record(path)? else {
        return Ok(None);
    };
    if record[field::ISSUE_ID] != issue || !record.get(field::SETTLED).is_some_and(Value::is_null) {
        return Ok(None);
    }

    Ok(record[field::CMD_STARTED]
        .as_u64()
        .map(|start| (start, record)))
}
