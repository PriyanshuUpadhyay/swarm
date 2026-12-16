//! CLI logs.

use super::*;
use std::path::{Path, PathBuf};
use std::time::Instant;
use swarm::providers::pi_file_id;

pub(crate) fn claude_chair_log(id: &str) -> Option<std::path::PathBuf> {
    let config = env::var_os("CLAUDE_CONFIG_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".claude"))
        })?;
    std::fs::read_dir(config.join("projects"))
        .ok()?
        .filter_map(Result::ok)
        .map(|entry| entry.path().join(format!("{id}.jsonl")))
        .find(|path| path.is_file())
}

pub(crate) fn codex_chair_log(id: &str, days: &[String; 3]) -> Option<std::path::PathBuf> {
    let home = env::var_os("CODEX_HOME")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            env::var_os("HOME").map(|home| std::path::PathBuf::from(home).join(".codex"))
        })?;
    let suffix = format!("-{id}.jsonl");
    days.iter()
        .filter_map(|day| std::fs::read_dir(home.join("sessions").join(day)).ok())
        .flatten()
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .find(|path| {
            path.is_file()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("rollout-") && name.ends_with(&suffix))
        })
}

fn read_worker_marker(path: PathBuf) -> Option<String> {
    use std::io::Read;
    use std::os::unix::fs::OpenOptionsExt;

    let file = std::fs::File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    let limit = swarm::paths::PREVIEW_BYTES;
    file.take(limit + 1).read_to_string(&mut text).ok()?;
    (text.len() as u64 <= limit).then_some(text)
}

pub(crate) fn pi_worker_sessions(
    root: &Path,
    session: &str,
    agent: &str,
    pane: &str,
) -> Option<PathBuf> {
    let valid = valid_session_id(session).is_ok() && swarm::bus::valid_agent_id(agent);
    if valid && !pane.is_empty() {
        let marker = pane_marker(root, session, agent, pane, PI_SESSIONS_MARKER);
        if let Some(dir) = read_worker_marker(marker).map(PathBuf::from)
            && dir.is_absolute()
            && dir.ends_with("sessions")
        {
            return Some(dir);
        }
    }

    // Older launches only saved the working directory of a profile-selected pane.
    let dir = swarm::providers::pi_agent_dir(&env::home_dir()?).join("sessions");
    if valid
        && dir.is_relative()
        && let Some(text) = read_worker_marker(profile_path(root, session, agent))
        && let Ok(route) = serde_json::from_str::<ProfileRoute>(&text)
        && route.pane == pane
        && route.cwd.is_absolute()
    {
        return Some(route.cwd.join(dir));
    }
    std::path::absolute(dir).ok()
}

/// Pi stores `<cwd>/<time>_<id>.jsonl` under the sessions directory. Check the same
/// deadline before opening each directory and while reading entries at both levels.
pub(crate) fn pi_session_files(
    dir: &Path,
    deadline: Option<Instant>,
) -> impl Iterator<Item = PathBuf> {
    let in_time = move || deadline.is_none_or(|end| Instant::now() < end);
    let entries = move |dir: &Path| {
        let mut children = in_time().then(|| std::fs::read_dir(dir).ok()).flatten();
        std::iter::from_fn(move || {
            if !in_time() {
                return None;
            }
            children.as_mut()?.next()
        })
        .filter_map(Result::ok)
        .map(|entry| entry.path())
    };
    entries(dir).flat_map(move |subdir| entries(&subdir))
}

/// Pi gives each tool command the file of its own session, so that comes first.
pub(crate) fn pi_session_file(id: &str) -> Option<PathBuf> {
    let file = PathBuf::from(env::var_os("PI_SESSION_FILE")?);
    if pi_file_id(&file)? != id || !file.is_file() {
        return None;
    }
    std::path::absolute(file).ok()
}

pub(crate) fn pi_log_in(id: &str, sessions: impl FnOnce() -> Option<PathBuf>) -> Option<PathBuf> {
    pi_session_file(id).or_else(|| {
        pi_session_files(&sessions()?, None)
            .find(|path| pi_file_id(path) == Some(id) && path.is_file())
    })
}

pub(crate) fn pi_chair_log(id: &str) -> Option<PathBuf> {
    pi_log_in(id, || {
        let agent = swarm::providers::pi_agent_dir(&env::home_dir()?);
        std::path::absolute(agent.join("sessions")).ok()
    })
}

/// The app reads a live chat's log from its session row, and a pi chair's file is known when
/// the chair is named, so it is recorded then.
pub(crate) fn record_pi_log(
    connection: &rusqlite::Connection,
    session: &str,
    chair: Option<(&str, &str)>,
) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(("pi", id)) = chair
        && let Some(log) = pi_chair_log(id)
    {
        swarm::store::set_chair_log(connection, session, &log)?;
    }
    Ok(())
}

/// An AGY conversation log under `~/.gemini/antigravity-cli/brain/<id>/.system_generated/logs/`.
pub(crate) fn agy_chair_log(id: &str) -> Option<std::path::PathBuf> {
    let home = env::var_os("HOME").map(std::path::PathBuf::from)?;
    let logs = home
        .join(".gemini/antigravity-cli/brain")
        .join(id)
        .join(".system_generated/logs");
    ["transcript_full.jsonl", "transcript.jsonl"]
        .into_iter()
        .map(|name| logs.join(name))
        .find(|path| path.is_file())
}

pub(crate) fn resolved_chair_log(row: &swarm::store::SessionRow) -> Option<std::path::PathBuf> {
    if let Some(path) = row.chair_log.as_deref().map(std::path::PathBuf::from)
        && path.is_file()
    {
        return Some(path);
    }
    let provider = row.chair_provider.as_deref()?;
    let id = row.chair_id.as_deref().filter(|id| valid_chair_id(id))?;
    match provider {
        "claude" => claude_chair_log(id),
        "codex" => codex_chair_log(id, &row.chair_days),
        "pi" => pi_chair_log(id),
        "agy" => agy_chair_log(id),
        _ => None,
    }
}

/// An agent's chat log, or the same Codex rollout under `archived_sessions/` once Codex has moved
/// it there from `sessions/<y>/<m>/<d>/`.
pub(crate) fn resolved_agent_log(log: String) -> String {
    let path = std::path::Path::new(&log);
    if path.is_file() {
        return log;
    }
    path.ancestors()
        .find(|dir| dir.file_name().is_some_and(|name| name == "sessions"))
        .and_then(|sessions| {
            Some(
                sessions
                    .parent()?
                    .join("archived_sessions")
                    .join(path.file_name()?),
            )
        })
        .filter(|archived| archived.is_file())
        .map_or(log, |archived| archived.to_string_lossy().into_owned())
}
