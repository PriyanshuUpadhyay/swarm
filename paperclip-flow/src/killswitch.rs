use crate::{
    group, lock,
    runfile::{self, LockedRun, RunFile, field, unix_secs},
    write_json,
};
use serde::Serialize;
use serde_json::json;
use std::{
    fs, io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const FLAG: &str = "stopped.json";
const SETTLEMENT_WAIT: Duration = Duration::from_secs(15);

#[derive(Serialize)]
pub struct StopReport {
    pub groups_stopped: Vec<String>,
    pub not_proved: Vec<String>,
    pub pause: Pause,
}

#[derive(Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Pause {
    NotSent,
}

pub fn stop(state: &Path) -> io::Result<StopReport> {
    let _operation = operation_lock(state)?;
    if !runfile::is_stopped(state) {
        write_json(
            &state.join(FLAG),
            &json!({"at_unix_secs": unix_secs(), "paperclip_paused": false}),
        )?;
    }

    let mut report = StopReport {
        groups_stopped: Vec::new(),
        not_proved: Vec::new(),
        pause: Pause::NotSent,
    };
    let mut attempts = Vec::new();
    for path in active_paths(state)? {
        let guard = LockedRun::acquire(path.clone())?;
        if let Some((id, proved)) = claim_and_stop(state, &guard)? {
            attempts.push((path, id, proved));
        }
    }

    for (path, id, proved) in attempts {
        if wait_for_settlement(&path)? && proved {
            report.groups_stopped.push(id);
        } else {
            report.not_proved.push(id);
        }
    }
    Ok(report)
}

fn operation_lock(state: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(state)?;
    lock::exclusive(
        &state.join("kill-switch.lock"),
        Instant::now() + lock::STATE_LOCK_WAIT,
    )
}

fn active_paths(state: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(runfile::dir(state)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if runfile::is_active(&path) && entry.file_type()?.is_file() {
            paths.push(path);
        }
    }
    paths.sort_unstable();
    Ok(paths)
}

fn claim_and_stop(state: &Path, guard: &LockedRun) -> io::Result<Option<(String, bool)>> {
    if guard.settled()?.is_some() {
        return Ok(None);
    }
    let Some(record) = guard.active()? else {
        return Ok(None);
    };
    if !record[field::CMD_STARTED].is_u64() {
        return Ok(None);
    }
    let Some((run, _)) = guard.verified_active(state)? else {
        return Ok(None);
    };
    let claimed = guard.stop_claimed(state, &run.run_id)?;
    if !claimed {
        let claims = state.join(runfile::STOP_CLAIMS_DIR);
        fs::create_dir_all(&claims)?;
        write_json(
            &claims.join(format!("{}.json", run.run_id)),
            &json!({"at_unix_secs": unix_secs()}),
        )?;
    }
    let proved = stop_group(&run, claimed);
    Ok(Some((run.run_id, proved)))
}

fn stop_group(run: &RunFile, already_claimed: bool) -> bool {
    let pgid = run.pgid;
    if group::process_start(pgid)
        .is_ok_and(|start| start.is_some_and(|start| start != run.leader_start_unix_secs))
    {
        return false;
    }
    group::stop_verified(pgid, &run.group_members).unwrap_or(false)
        || (already_claimed && group::members(pgid).is_ok_and(|members| members.is_empty()))
}

fn wait_for_settlement(path: &Path) -> io::Result<bool> {
    let deadline = Instant::now() + SETTLEMENT_WAIT;
    loop {
        if runfile::read_settled(path)?.is_some() {
            return Ok(true);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}
