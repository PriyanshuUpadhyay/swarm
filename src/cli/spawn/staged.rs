//! Per-pane state shared by a replacement launch, exit hooks and transcript readers.

use super::*;
use std::fs::{self, File};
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
    // Ordinary Pi launches use this id. A seat-wide marker cannot identify a replacement.
    format!("{session}-{agent}")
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
    use std::os::unix::fs::OpenOptionsExt;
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
