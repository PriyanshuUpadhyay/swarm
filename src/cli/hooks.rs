//! CLI hooks.

use super::*;

mod owner_notices;
pub(crate) use owner_notices::*;

/// What one hook call reports: the session and agent, the state with its detail and wait kind,
/// and the chat log path from the payload.
#[derive(Debug, PartialEq)]
pub(crate) struct HookReport {
    pub(crate) session: String,
    pub(crate) agent: String,
    pub(crate) state: Option<AgentState>,
    pub(crate) log: Option<std::path::PathBuf>,
    pub(crate) provider: Provider,
    pub(crate) usage_provider: Option<Provider>,
}

/// The chat log a hook payload names, only when it is an absolute path to an existing `.jsonl`
/// file. Claude and Codex send `transcript_path`, which Codex may leave null; AGY sends
/// `transcriptPath`.
pub(crate) fn hook_log(payload: &serde_json::Value) -> Option<std::path::PathBuf> {
    let path = ["transcript_path", "transcriptPath"]
        .iter()
        .find_map(|name| payload.get(*name)?.as_str())
        .map(std::path::PathBuf::from)?;
    (path.is_absolute()
        && path
            .extension()
            .is_some_and(|extension| extension == "jsonl")
        && path.is_file())
    .then_some(path)
}

/// What one hook call reports, or None when the caller is no swarm agent or the event says
/// nothing about state and names no chat log. AGY sends no event name in its payload.
pub(crate) fn hook_report(
    provider: Option<&str>,
    event: Option<&str>,
    payload: &str,
    env: impl Fn(&str) -> Option<String>,
) -> Result<Option<HookReport>, Box<dyn std::error::Error>> {
    let provider = provider
        .and_then(Provider::parse)
        .ok_or("swarm hook: expected a provider and optional event")?;
    let (Some(session), Some(agent)) = (env("SWARM_SESSION_ID"), env("SWARM_AGENT_ID")) else {
        return Ok(None);
    };
    let payload: serde_json::Value = match payload.trim() {
        "" => serde_json::json!({}),
        text => serde_json::from_str(text)?,
    };
    let event = event
        .or_else(|| payload.get("hook_event_name")?.as_str())
        .unwrap_or_default();
    let state = swarm::host::hook_state(provider, event, &payload);
    let log = hook_log(&payload);
    if state.is_none() && log.is_none() {
        return Ok(None);
    }
    let usage_provider = (event == "Stop"
        && state.is_some()
        && matches!(provider, Provider::Claude | Provider::Codex))
    .then_some(provider);
    Ok(Some(HookReport {
        session: valid_session_id(&session)?,
        agent,
        state,
        log,
        provider,
        usage_provider,
    }))
}

/// All of `reader` if it closes within `limit`, else None. The read runs on its own thread, so
/// a writer that keeps the pipe open cannot hold the caller past the limit.
pub(crate) fn read_within<R: std::io::Read + Send + 'static>(
    mut reader: R,
    limit: std::time::Duration,
) -> Option<String> {
    let (sender, text) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut payload = String::new();
        let _ = sender.send(reader.read_to_string(&mut payload).map(|_| payload));
    });
    text.recv_timeout(limit).ok()?.ok()
}

/// The command names of `pid` and its ancestors, nearest first.
fn ancestor_commands(mut pid: u32) -> Vec<String> {
    let mut names = Vec::new();
    let mut seen = std::collections::HashSet::new();
    while pid > 1 && seen.insert(pid) {
        let Ok(output) = std::process::Command::new("ps")
            .args(["-o", "ppid=,comm=", "-p", &pid.to_string()])
            .output()
        else {
            break;
        };
        let text = String::from_utf8_lossy(&output.stdout);
        let Some((parent, name)) = text.trim().split_once(char::is_whitespace) else {
            break;
        };
        names.push(name.trim().to_owned());
        let Ok(parent) = parent.parse() else { break };
        pid = parent;
    }
    names
}

/// A hook of a CLI that runs inside the agent's own CLI, such as `agy -p` from an AGY chair's
/// shell: it inherits the chair's SWARM_* variables, so two `cli` processes sit above the hook.
pub(crate) fn nested_run(commands: &[String], cli: &str) -> bool {
    commands
        .iter()
        .filter(|name| {
            std::path::Path::new(name)
                .file_name()
                .is_some_and(|n| n == cli)
        })
        .count()
        > 1
}

/// State hooks return promptly. Claude's PermissionRequest additionally waits within its longer
/// registration budget. An error reports no decision, so Claude's own dialog remains usable.
pub(crate) fn hook(
    provider: Option<&str>,
    event: Option<&str>,
) -> Result<Option<serde_json::Value>, Box<dyn std::error::Error>> {
    // A caller that is no swarm agent is done before its stdin is read.
    if env::var_os("SWARM_SESSION_ID").is_none() || env::var_os("SWARM_AGENT_ID").is_none() {
        return Ok(None);
    }
    let payload = read_within(std::io::stdin(), std::time::Duration::from_secs(2))
        .ok_or("swarm hook: stdin did not close within 2 s")?;
    let Some(report) = hook_report(provider, event, &payload, |name| env::var(name).ok())? else {
        return Ok(None);
    };
    // A nested run speaks for no agent; its log once replaced a chat's own (ADR 0110).
    if nested_run(&ancestor_commands(std::process::id()), report.provider.id()) {
        return Ok(None);
    }
    let connection = swarm::store::open(&swarm::paths::sqlite_db()?)?;
    let root = swarm::paths::root_dir()?;
    // The providers give a hook about 3 s; a busy bus loses this report rather than the turn.
    connection.busy_timeout(std::time::Duration::from_secs(1))?;
    // A CLI that the agent starts, such as a probe `agy -p`, inherits its SWARM_* variables, and
    // its hook once wrote its own log over a pi chat's log. Only the agent's own CLI speaks for it.
    // An unknown CLI lets the hook through: a chair with no agent row reads as an error here and
    // must still store its log, and a busy bus fails the writes below anyway.
    if report.agent != "orchestrator"
        && let Ok(pane) = env::var("SWARM_PTY_PANE").or_else(|_| env::var("TMUX_PANE"))
        && let Ok(Some(current)) =
            swarm::store::pane_of(&connection, &report.session, &report.agent)
        && current != pane
    {
        return Ok(None);
    }
    if swarm::store::stored_provider_of(&connection, &report.session, &report.agent)
        .ok()
        .flatten()
        .is_some_and(|cli| cli.known() != Some(report.provider))
    {
        return Ok(None);
    }
    if let Some(log) = &report.log {
        store_log(&connection, &report.session, &report.agent, log)?;
    }
    let payload: serde_json::Value = if payload.trim().is_empty() {
        serde_json::json!({})
    } else {
        serde_json::from_str(&payload)?
    };
    let mut payload = payload;
    if let Some(event) = event {
        payload["hook_event_name"] = event.into();
    }
    let stored = if let Some(state) = &report.state {
        store_state(
            &connection,
            &report.session,
            &report.agent,
            state,
            Source::Hook,
            unix_now()?,
        )?
    } else {
        false
    };
    // A broken handoff must not discard the state report.
    if report.provider == Provider::Claude {
        swarm::permission::close_permission_requests(
            &root,
            &report.session,
            &report.agent,
            &payload,
            permission_now_ms()?,
        )?;
    }
    if stored {
        if let Some(provider) = report.usage_provider {
            // Store the state before a usage read can wait on the log or bus.
            let _ =
                swarm::store::update_usage(&connection, &report.session, &report.agent, provider);
        }
        if report.provider == Provider::Claude && swarm::permission::is_request(&payload) {
            return wait_for_permission(&root, &report.session, &report.agent, &payload);
        }
    }
    Ok(None)
}

/// The orchestrator is the chair, so its log is the chat's log. Until a hook stores it, `swarm
/// sessions --json` and serve look it up from the chair's id (ADR 0131).
pub(crate) fn store_log(
    connection: &rusqlite::Connection,
    session: &str,
    agent: &str,
    log: &std::path::Path,
) -> Result<(), Box<dyn std::error::Error>> {
    swarm::store::set_log(connection, session, agent, log)?;
    if agent == "orchestrator" {
        swarm::store::set_chair_log(connection, session, log)?;
    }
    Ok(())
}

/// Stores an agent's own report of its state, from `source` (`hook` or `host`) at `at`, and posts
/// a notice when it becomes blocked, or when the chair ends a turn or its turn ends in an error. A
/// turn that the owner stopped posts nothing, because the owner was there. False when the session
/// holds no such agent.
pub(crate) fn store_state(
    connection: &rusqlite::Connection,
    session: &str,
    agent: &str,
    report: &AgentState,
    source: Source,
    at: i64,
) -> Result<bool, Box<dyn std::error::Error>> {
    // A report for a missing agent gets no notice.
    let Some(old) = swarm::store::set_state(connection, session, agent, report, source, at)? else {
        return Ok(false);
    };
    let busy = old.as_ref().is_some_and(AgentState::busy);
    match report {
        AgentState::Waiting { kind, .. } if !matches!(old, Some(AgentState::Waiting { .. })) => {
            notice_blocked(connection, session, agent, *kind)?;
        }
        AgentState::Done {
            reply,
            by_owner: false,
        } if busy => {
            notice_chair_done(connection, session, agent, reply.as_deref(), at)?;
        }
        AgentState::Failed(detail) if busy => {
            notice_failed(connection, session, agent, detail.as_deref())?;
        }
        AgentState::Working
        | AgentState::Waiting { .. }
        | AgentState::Done { .. }
        | AgentState::Failed(_)
        | AgentState::Idle => {}
    }
    Ok(true)
}

/// Opens `swarm.db` (when present) and stores one `Source::Host` state report for `(session, agent)`.
pub(crate) fn store_host_state(
    root: &std::path::Path,
    session: &str,
    agent: &str,
    report: &AgentState,
) {
    if session.is_empty() || agent.is_empty() {
        return;
    }

    let db = root.join("swarm.db");
    if !db.is_file() {
        return;
    }

    let Ok(now) = super::unix_now() else {
        return;
    };

    if let Ok(connection) = swarm::store::open(&db) {
        let _ = connection.busy_timeout(std::time::Duration::from_secs(1));
        let _ = store_state(&connection, session, agent, report, Source::Host, now);
    }
}

/// Reads a pane's raw output until it closes and stores each OSC 7501 report in it, so an agent
/// that speaks the Program Status Protocol needs no swarm hook. The adapter pipes the pane here.
pub(crate) fn status_feed() -> Result<(), Box<dyn std::error::Error>> {
    use std::io::Read;
    let (Ok(session), Ok(agent)) = (env::var("SWARM_SESSION_ID"), env::var("SWARM_AGENT_ID"))
    else {
        return Ok(());
    };
    let mut scanner = swarm::host::StatusScanner::default();
    let mut seen_work = false;
    // A replacement has a new Pi session even though it keeps the worker id.
    let pi_id = pi_worker_id(&swarm::paths::root_dir()?, &session, &agent);
    // pi writes the file just after it reports working and then reports nothing until the turn
    // ends, so after a working report the pane's output looks too, at most once a second. Another
    // CLI under `swarm pty` reports too, but its log comes from its hooks, so it looks for none.
    let mut logged = swarm::paths::sqlite_db()
        .and_then(|db| swarm::store::open(&db))
        .and_then(|connection| swarm::store::stored_provider_of(&connection, &session, &agent))
        .ok()
        .flatten()
        .is_some_and(|provider| provider.known() != Some(Provider::Pi));
    let mut looked: Option<std::time::Instant> = None;
    let mut stdin = std::io::stdin().lock();
    let mut chunk = [0; 8192];
    loop {
        let read = stdin.read(&mut chunk)?;
        if read == 0 {
            return Ok(());
        }
        if seen_work
            && !logged
            && looked.is_none_or(|at| at.elapsed() >= std::time::Duration::from_secs(1))
        {
            looked = Some(std::time::Instant::now());
            if let Some(path) = pi_chair_log(&pi_id) {
                match swarm::paths::sqlite_db()
                    .and_then(|db| swarm::store::open(&db))
                    .and_then(|connection| {
                        connection.busy_timeout(std::time::Duration::from_secs(1))?;
                        store_log(&connection, &session, &agent, &path)
                    }) {
                    Ok(()) => logged = true,
                    Err(error) => eprintln!("swarm status-feed: {error}"),
                }
            }
        }
        for body in scanner.push(&chunk[..read]) {
            let Some(report) = swarm::host::program_status(&body, seen_work) else {
                continue;
            };
            seen_work |= report == AgentState::Working;
            let stored = swarm::paths::sqlite_db()
                .and_then(|db| swarm::store::open(&db))
                .and_then(|connection| {
                    connection.busy_timeout(std::time::Duration::from_secs(1))?;
                    if !logged && let Some(path) = pi_chair_log(&pi_id) {
                        store_log(&connection, &session, &agent, &path)?;
                        logged = true;
                    }
                    store_state(
                        &connection,
                        &session,
                        &agent,
                        &report,
                        Source::Hook,
                        unix_now()?,
                    )
                });
            // The feed must keep reading, or the pane's output backs up; a lost report is the
            // smaller harm, and the next one corrects it.
            if let Err(error) = stored {
                eprintln!("swarm status-feed: {error}");
            }
        }
    }
}

#[cfg(test)]
#[path = "hooks/tests.rs"]
mod tests;
