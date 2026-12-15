//! CLI pane commands.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;
use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

// Serve allows 20 s for the CLI. Leave 1 s for startup and returning the result.
const FLOW_WRITE_TIMEOUT: Duration = Duration::from_secs(4);

pub(crate) fn pane_commands(connection: &rusqlite::Connection, agent_id: &str) -> CliResult {
    let session_id = session_id()?;
    let (cwd, chair_provider): (String, Option<String>) = connection.query_row(
        "SELECT cwd, chair_provider FROM session WHERE id = ?1",
        [&session_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let agent = swarm::store::agents(connection, &session_id)?
        .into_iter()
        .find(|agent| agent.id == *agent_id)
        .ok_or("swarm: unknown agent")?;
    let provider = agent
        .provider
        .or_else(|| {
            chair_provider
                .filter(|_| agent_id == "orchestrator")
                .map(swarm::providers::StoredProvider::parse)
        })
        .and_then(|name| name.known())
        .ok_or("swarm: this agent's CLI is unknown")?;
    let account_provider = agent
        .model
        .as_deref()
        .and_then(|model| provider.account_provider(model));
    let env = match (agent.account.as_deref(), account_provider) {
        (Some(name), Some(account_provider)) => {
            swarm::profiles::native::launch_env(account_provider, name)?
        }
        _ => Default::default(),
    };
    // ponytail: the store keeps no folder per agent, so a child launched with another
    // --cwd gets the chat folder's list. Store the launch folder if that shows up wrong.
    let deadline = swarm::profiles::native::deadline(15);
    print_json(&swarm::commands::list(
        provider,
        &env,
        std::path::Path::new(&cwd),
        deadline,
    ))
}

fn require_flow_chair(
    connection: &rusqlite::Connection,
    adapter: &mut swarm::adapter::Adapter,
    session: &str,
    agent: &str,
    pane: &str,
    ready_by: Instant,
) -> CliResult {
    if agent != "orchestrator" || adapter.name != "tmux-swarm" {
        return Err("swarm: Flow can only send to this chat's chair".into());
    }
    let provider = swarm::store::provider_of(connection, session, agent)?
        .ok_or("swarm: unknown chair provider")?;

    // A fresh launch may still be drawing its input box. A timeout must never
    // fall through to typing, even if the terminal itself still exists.
    adapter.deadline = Some(ready_by);

    loop {
        match flow_chair(adapter, session, pane, provider)? {
            FlowChair::Ready => break,
            FlowChair::Missing | FlowChair::Unverified => {
                return Err("swarm: cannot verify the running chair".into());
            }
            FlowChair::Starting => {
                let left = ready_by.saturating_duration_since(Instant::now());
                std::thread::sleep(RING_POLL.min(left));
            }
        }
    }

    let (archived, continued) = swarm::store::continuation_source_state(connection, session)?;
    if archived {
        return Err("This chat is archived. Unarchive it first.".into());
    }
    if continued {
        return Err(swarm::store::CHAT_CONTINUED_MESSAGE.into());
    }
    if swarm::store::require_pane(connection, session, agent)? != pane
        || swarm::store::provider_of(connection, session, agent)? != Some(provider)
    {
        return Err("swarm: the chat's target changed".into());
    }

    // The inherited directory survives a rename. The saved path must still name it.
    let cwd = swarm::store::session_cwd(connection, session)?.ok_or("swarm: unknown chat")?;
    let path = std::path::Path::new(&cwd);
    if !path.is_absolute() || !path.is_dir() {
        return Err("The chat folder is missing.".into());
    }
    if path.canonicalize()? != std::env::current_dir()? {
        return Err("The chat folder changed.".into());
    }
    Ok(())
}

pub(crate) fn type_into(
    root: &std::path::Path,
    connection: &mut rusqlite::Connection,
    agent_id: &str,
    handoff_pane: Option<&str>,
    handoff_source: Option<&str>,
    flow_followup: bool,
) -> CliResult {
    let ready_by = Instant::now() + RING_READY_TIMEOUT;
    let text = std::io::read_to_string(std::io::stdin())?;
    if text.trim().is_empty() {
        return Err("swarm: empty text".into());
    }

    let session_id = session_id()?;
    let target = handoff_pane
        .map(|pane| reserve_pane_input(root, &session_id, agent_id, pane))
        .transpose()?;
    if let Some(file) = &target
        && file.metadata()?.len() > 0
    {
        return Err("swarm: the handoff destination received terminal input".into());
    }

    let pane = swarm::store::require_pane(connection, &session_id, agent_id)?;
    let mut adapter = swarm::adapter::load(root, &adapter_name())?;
    if flow_followup {
        require_flow_chair(
            connection,
            &mut adapter,
            &session_id,
            agent_id,
            &pane,
            ready_by,
        )?;
    } else if !adapter.has_pane(&pane)? {
        return Err("swarm: this chat's pane has closed; start a new chat or switch model".into());
    }

    if let Some(expected) = handoff_pane {
        if pane != expected {
            return Err("swarm: handoff pane changed".into());
        }
        if swarm::question::active_by_agent(root, &session_id)?.contains_key(agent_id) {
            return Err("swarm: answer the pending owner question before handoff".into());
        }
        let provider = swarm::store::provider_of(connection, &session_id, agent_id)?
            .ok_or("swarm: unknown handoff provider")?;
        require_empty_composer(&adapter, &pane, provider)?;
    }

    // Marked before typing, which takes a second or more, so the row turns at once.
    let now = unix_now()?;
    swarm::store::mark_sent(connection, &session_id, agent_id, Some(now))?;

    let typed = if handoff_pane.is_some() {
        // Only consume the source marker after mark_sent succeeds. From ring
        // onward a timeout cannot prove Enter failed, so never retry.
        let source = handoff_source
            .map(|old| retire_source(root, connection, &session_id, agent_id, old))
            .transpose();

        source.and_then(|_guard| {
            adapter.run("ring", &[("pane", &pane), ("text", &text)])?;
            Ok(())
        })
    } else if flow_followup {
        // Never start a late write. Once it starts, allow time for both text and Enter.
        adapter.check_deadline().and_then(|()| {
            adapter.deadline = Some(ready_by + FLOW_WRITE_TIMEOUT);
            let vars = [
                ("pane", pane.as_str()),
                ("text", text.as_str()),
                ("flow_followup", "1"),
            ];
            adapter.run("ring", &vars).map(|_| ())
        })
    } else {
        type_text(
            connection,
            &adapter,
            root,
            &session_id,
            agent_id,
            &pane,
            &text,
        )
    };

    if let Err(error) = typed {
        return clear_failed_send(connection, &session_id, agent_id, error);
    }
    if handoff_held(root, &session_id, agent_id, &pane)
        && let Err(err) = std::fs::remove_file(handoff_path(root, &session_id, agent_id, &pane))
    {
        eprintln!("swarm: could not release the handoff hold: {err}");
    }
    Ok(())
}

fn clear_failed_send(
    connection: &rusqlite::Connection,
    session_id: &str,
    agent_id: &str,
    error: Box<dyn std::error::Error>,
) -> CliResult {
    if let Err(cleanup) = swarm::store::mark_sent(connection, session_id, agent_id, None) {
        // A cleanup error must not make Flow retry text that may already have been sent.
        if !error.is::<crate::SendUnconfirmed>() {
            return Err(cleanup);
        }
        eprintln!("swarm: could not clear the sent marker: {cleanup}");
    }
    Err(error)
}

#[test]
fn sent_marker_cleanup_failure_preserves_unconfirmed_send() -> CliResult {
    let db = swarm::store::open(Path::new(":memory:"))?;
    let session = swarm::store::create_session(&db, TalkMode::Lane, Path::new("/"), None, None)?;
    swarm::store::add_agent(&db, &session, "coder", "coder")?;
    swarm::store::mark_sent(&db, &session, "coder", Some(1))?;
    db.execute_batch(
        "CREATE TRIGGER refuse_cleanup BEFORE UPDATE OF sent_at ON agent
         WHEN NEW.sent_at IS NULL BEGIN SELECT RAISE(ABORT, 'cleanup refused'); END;",
    )?;

    let result = clear_failed_send(&db, &session, "coder", crate::SendUnconfirmed.into());
    assert!(
        matches!(&result, Err(e) if e.is::<crate::SendUnconfirmed>()),
        "{result:?}"
    );
    Ok(())
}

fn retire_source(
    root: &Path,
    connection: &rusqlite::Connection,
    session: &str,
    agent: &str,
    old: &str,
) -> CliResult<File> {
    let old = valid_session_id(old)?;
    if agent != "orchestrator" || old == session {
        return Err("swarm: invalid chair handoff source".into());
    }
    let path = root.join(format!("runs/{old}/orchestrator.profile.json"));
    let route: ProfileRoute = serde_json::from_slice(&std::fs::read(&path)?)?;
    let guard = reserve_pane_input(root, &old, agent, &route.pane)?;
    if swarm::store::require_pane(connection, &old, agent)? != route.pane {
        return Err("swarm: the source chair changed before handoff".into());
    }

    std::fs::remove_file(path)?;
    Ok(guard)
}

/// The same inode must survive detach, replacement and a late ticket redemption.
/// Only its length records input, never any of the terminal bytes.
pub(crate) fn pane_input_file(
    root: &Path,
    session: &str,
    agent: &str,
    pane: &str,
) -> CliResult<File> {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let session = valid_session_id(session)?;
    if !swarm::bus::valid_agent_id(agent) {
        return Err("swarm: invalid terminal agent".into());
    }
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(root.join("runs").join(&session))?;

    let path = pane_marker(root, &session, agent, pane, "input");
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)?;

    if !file.metadata()?.is_file() {
        return Err("swarm: invalid terminal input record".into());
    }
    Ok(file)
}

pub(crate) fn reserve_pane_input(
    root: &Path,
    session: &str,
    agent: &str,
    pane: &str,
) -> CliResult<File> {
    let file = pane_input_file(root, session, agent, pane)?;
    file.try_lock().map_err(|err| match err {
        std::fs::TryLockError::WouldBlock => {
            "swarm: terminal attached or pane handoff in progress".to_string()
        }
        std::fs::TryLockError::Error(err) => format!("swarm: cannot lock terminal input: {err}"),
    })?;
    Ok(file)
}

pub(crate) fn handoff_path(
    root: &std::path::Path,
    session: &str,
    agent: &str,
    pane: &str,
) -> std::path::PathBuf {
    crate::cli::pane_marker(root, session, agent, pane, "pending")
}

pub(crate) fn handoff_held(root: &std::path::Path, session: &str, agent: &str, pane: &str) -> bool {
    handoff_path(root, session, agent, pane)
        .try_exists()
        .unwrap_or(true)
}

fn require_empty_composer(
    adapter: &swarm::adapter::Adapter,
    pane: &str,
    provider: Provider,
) -> CliResult {
    let ((state, prompt, queue), limit) =
        read_listing_screen(adapter, pane, Some(provider), None, None)
            .ok_or("swarm: cannot read the handoff pane")?;
    if prompt.is_some() {
        return Err("swarm: handoff paused for a question".into());
    }
    if limit.is_some() {
        return Err("swarm: handoff runner has reached its usage limit".into());
    }
    if !matches!(state, AgentState::Idle | AgentState::Done { .. }) {
        return Err("swarm: handoff runner is not idle".into());
    }

    if queue.is_some_and(|items| !items.is_empty()) {
        return Err("swarm: queued messages are waiting; handoff not sent".into());
    }
    if pty_host::acp_status(pane).is_some() {
        return Ok(());
    }

    let rows = adapter
        .capture_within(&[("pane", pane)], std::time::Duration::from_secs(2))
        .ok_or("swarm: cannot check the handoff composer")?;
    if swarm::screen::prompt(&rows).is_some() {
        return Err("swarm: handoff paused for a question".into());
    }
    check_empty_input(provider, &rows)
}

#[test]
fn only_a_visibly_blank_input_is_safe_for_handoff() {
    for rows in [
        include_str!("../../tests/fixtures/screens/codex-idle.txt"),
        "› ? for shortcuts is confusing; fix it\n\n  ? for shortcuts",
        "› unsent draft\n  ›\n\n  ? for shortcuts",
        "› unsent draft\n›",
        "››",
        "›\n  ? for shortcuts is confusing; fix it",
        "›\n  ? for shortcuts",
    ] {
        assert!(check_empty_input(Provider::Codex, rows).is_err(), "{rows}");
    }

    for rows in [
        "›",
        "›\n\n  ? for shortcuts",
        "›\n\n  ? for shortcuts   99% context left",
    ] {
        assert!(check_empty_input(Provider::Codex, rows).is_ok(), "{rows}");
    }

    for rows in [
        include_str!("../../tests/fixtures/screens/claude-idle.txt"),
        "────\n❯ Try \"read the migration\"\n────",
        "────\n❯❯\n────",
    ] {
        assert!(check_empty_input(Provider::Claude, rows).is_err(), "{rows}");
    }
    assert!(check_empty_input(Provider::Claude, "────\n❯\n────").is_ok());
}

pub(crate) fn check_empty_input(provider: Provider, rows: &str) -> CliResult {
    let text = swarm::screen::composer(provider, rows)
        .ok_or("swarm: cannot identify the handoff input box")?;
    if provider == Provider::Codex {
        if blank_codex_input(rows) {
            return Ok(());
        }
    } else if text.is_empty() {
        return Ok(());
    }

    // Plain text captures do not distinguish a suggested prompt from the same typed text.
    if (provider == Provider::Claude && text.starts_with("Try "))
        || (provider == Provider::Codex && text.starts_with("Ask Codex to do anything"))
    {
        return Err("swarm: cannot distinguish a placeholder from a draft; handoff stopped".into());
    }
    Err("swarm: handoff requires a visibly empty input box".into())
}

// A final marker can itself be a continuation of a draft. Accept just one prompt
// line and an optional shortcut footer, never a shortcut substring in owner text.
fn blank_codex_input(rows: &str) -> bool {
    let mut lines = rows.trim_end().lines();
    let marker = lines.find(|line| line.trim_start().starts_with('›'));
    if marker.map(str::trim_end) != Some("›") {
        return false;
    }
    let Some(gap) = lines.next() else {
        return true;
    };
    if !gap.trim().is_empty() {
        return false;
    }

    let Some(status) = lines
        .next()
        .and_then(|line| line.strip_prefix("  ? for shortcuts"))
    else {
        return false;
    };

    lines.next().is_none()
        && (status.is_empty()
            || status.starts_with(' ')
                && status
                    .trim_start()
                    .strip_suffix("% context left")
                    .is_some_and(|n| n.parse::<u8>().is_ok_and(|value| value <= 100)))
}
