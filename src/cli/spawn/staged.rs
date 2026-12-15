//! Per-pane state shared by a replacement launch, exit hooks and transcript readers.

use super::*;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub(crate) fn pane_marker(
    root: &Path,
    session: &str,
    agent: &str,
    pane: &str,
    suffix: &str,
) -> PathBuf {
    // Pane IDs come from an adapter and need not be safe path components.
    let key = failure_digest(pane);
    root.join(format!("runs/{session}/{agent}.{key}.{suffix}"))
}

pub(crate) fn pi_worker_id(root: &Path, session: &str, agent: &str, pane: &str) -> String {
    if valid_session_id(session).is_ok()
        && swarm::bus::valid_agent_id(agent)
        && let Ok(id) = fs::read_to_string(pane_marker(root, session, agent, pane, "pi-id"))
        && let Ok(id) = valid_session_id(&id)
    {
        return id;
    }
    // Ordinary Pi launches use this id. A live pane never consults another pane's marker.
    format!("{session}-{agent}")
}

/// Pi can create a log before its path is recorded. Resolve the current pane, not a former seat.
pub(crate) fn worker_log_path(
    root: &Path,
    session: &str,
    row: &swarm::store::AgentRow,
) -> Option<PathBuf> {
    if let Some(path) = row.log.as_deref().filter(|path| !path.is_empty()) {
        return Some(path.into());
    }
    if row.provider.as_ref()?.known()? != Provider::Pi {
        return None;
    }

    let pane = row.pane.as_deref().unwrap_or_default();
    let id = pi_worker_id(root, session, &row.id, pane);
    pi_log_in(&id, || pi_worker_sessions(root, session, &row.id, pane))
}

pub(super) fn verify_worker_log(path: Option<PathBuf>, expected: &str) -> CliResult {
    let Some(path) = path else {
        if expected != WORKER_LOG_ABSENT {
            return Err("swarm: worker transcript disappeared before replacement".into());
        }
        return Ok(());
    };
    if expected == WORKER_LOG_ABSENT {
        return Err("swarm: worker transcript appeared before replacement".into());
    }

    if !path.is_absolute() {
        return Err("swarm: worker transcript path is not absolute".into());
    }
    let file = File::options()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(&path)?;
    let before = file.metadata()?;
    if !before.is_file() {
        return Err("swarm: worker transcript is not a regular file".into());
    }

    let mut bytes = Vec::new();
    let size = file
        .take(HANDOFF_HISTORY_BYTES + 1)
        .read_to_end(&mut bytes)?;
    if size as u64 > HANDOFF_HISTORY_BYTES {
        return Err("swarm: worker transcript exceeds the handoff limit".into());
    }

    let digest = failure_digest(bytes);
    let after = fs::metadata(path)?;
    if digest != expected || after.len() != size as u64 || after.modified()? != before.modified()? {
        return Err("swarm: worker transcript changed before replacement".into());
    }
    Ok(())
}

/// Publish the hold and Pi identity before the new row becomes visible. Keep a
/// second key only for a closed seat: clear_pane removes its live lookup key.
pub(super) fn commit_handoff(
    root: &Path,
    session: &str,
    agent: &str,
    pane: &str,
    pi_id: Option<&str>,
    publish: impl FnOnce() -> CliResult,
) -> CliResult {
    let mut changes = Vec::new();
    let mut replace = |path: PathBuf, text: &str| -> std::io::Result<()> {
        let previous = match fs::read_to_string(&path) {
            Ok(previous) => Some(previous),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(err),
        };
        swarm::paths::write_atomic(&path, text)?;
        changes.push((path, previous));
        Ok(())
    };

    let installed = (|| -> CliResult {
        replace(
            crate::cli::handoff_path(root, session, agent, pane),
            "handoff",
        )?;
        if let Some(id) = pi_id {
            for key in [pane, ""] {
                replace(pane_marker(root, session, agent, key, "pi-id"), id)?;
            }
        }
        publish()
    })();

    if installed.is_err() {
        for (path, previous) in changes.into_iter().rev() {
            let restored = match previous {
                Some(text) => swarm::paths::write_atomic(&path, &text),
                None => fs::remove_file(&path),
            };
            if let Err(error) = restored {
                eprintln!("swarm: could not restore {}: {error}", path.display());
            }
        }
    }
    installed
}

pub(super) struct StagedPane<'a> {
    pub(super) pane: &'a str,
    marker: PathBuf,
}

impl<'a> StagedPane<'a> {
    pub(super) fn begin(root: &Path, session: &str, agent: &str, pane: &'a str) -> CliResult<Self> {
        let marker = pane_marker(root, session, agent, pane, "staged");
        swarm::paths::write_atomic(&marker, "staged")?;
        Ok(Self { pane, marker })
    }

    // Lock before opening SQLite's writer. An earlier exit truncates the marker, while
    // an exit racing the swap must see the committed row before deciding who exited.
    pub(super) fn guard_install(&self) -> CliResult<File> {
        let file = File::open(&self.marker)?;
        file.try_lock()
            .map_err(|error| format!("swarm: cannot reserve staged pane: {error}"))?;
        if file.metadata()?.len() == 0 {
            return Err("swarm: replacement exited before installation".into());
        }
        Ok(file)
    }
}

impl Drop for StagedPane<'_> {
    fn drop(&mut self) {
        if let Err(error) = fs::remove_file(&self.marker) {
            eprintln!("swarm: could not remove staged pane marker: {error}");
        }
    }
}

/// Call before looking up the exiting pane's row, which can still name its predecessor.
pub(crate) fn record_staged_exit(root: &Path, session: &str, agent: &str, pane: &str) -> CliResult {
    if !swarm::bus::valid_agent_id(agent) {
        return Ok(());
    }

    let marker = pane_marker(root, &valid_session_id(session)?, agent, pane, "staged");
    let file = match File::options()
        .write(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(marker)
    {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };

    file.lock()?;
    file.set_len(0)?;
    Ok(())
}
