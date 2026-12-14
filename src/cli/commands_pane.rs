//! CLI pane commands.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;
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
        if let Some(source) = handoff_source {
            let old = valid_session_id(source)?;
            if agent_id != "orchestrator" || old == session_id {
                return Err("swarm: invalid chair handoff source".into());
            }

            // All no-send checks passed. A timeout during ring cannot prove that Enter failed.
            let path = root.join(format!("runs/{old}/orchestrator.profile.json"));
            let route: ProfileRoute = serde_json::from_slice(&std::fs::read(&path)?)?;
            if swarm::store::require_pane(connection, &old, agent_id)? != route.pane {
                return Err("swarm: the source chair changed before handoff".into());
            }
            std::fs::remove_file(path)?;
        }
    }

    // Marked before typing, which takes a second or more, so the row turns at once.
    let now = unix_now()?;
    swarm::store::mark_sent(connection, &session_id, agent_id, Some(now))?;

    let typed = if handoff_pane.is_some() {
        // No retries: Enter could accept a prompt that arrived after the handoff.
        adapter
            .run("ring", &[("pane", &pane), ("text", &text)])
            .map(|_| ())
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

    if typed.is_err() {
        swarm::store::mark_sent(connection, &session_id, agent_id, None)?;
    }
    if typed.is_ok()
        && handoff_held(root, &session_id, agent_id, &pane)
        && let Err(err) = std::fs::remove_file(handoff_path(root, &session_id, agent_id, &pane))
    {
        eprintln!("swarm: could not release the handoff hold: {err}");
    }
    typed
}

fn handoff_path(
    root: &std::path::Path,
    session: &str,
    agent: &str,
    pane: &str,
) -> std::path::PathBuf {
    crate::cli::pane_marker(root, session, agent, pane, "pending")
}

pub(crate) fn hold_handoff(
    root: &std::path::Path,
    session: &str,
    agent: &str,
    pane: &str,
) -> CliResult {
    swarm::paths::write_atomic(&handoff_path(root, session, agent, pane), "handoff")?;
    Ok(())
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
    if swarm::screen::prompt(&rows).is_some() || !empty_input(provider, &rows) {
        return Err("swarm: handoff requires an empty input box".into());
    }
    Ok(())
}

#[test]
fn a_hint_like_draft_is_not_a_footer() {
    assert!(empty_input(
        Provider::Codex,
        include_str!("../../tests/fixtures/screens/codex-idle.txt")
    ));
    assert!(!empty_input(
        Provider::Codex,
        "› ? for shortcuts is confusing; fix it\n\n  ? for shortcuts"
    ));
    assert!(!empty_input(
        Provider::Claude,
        "────\n❯ Try \"read the migration\"\n────"
    ));
}

// A fresh native CLI can draw a hint in the empty box and status below it.
pub(crate) fn empty_input(provider: Provider, rows: &str) -> bool {
    let Some(text) = swarm::screen::composer(provider, rows) else {
        return false;
    };
    if text.is_empty() {
        return true;
    }

    match provider {
        Provider::Codex => {
            // A shortcut footer is a separate status row, never part of the prompt line.
            let mut lines = rows.trim_end().lines().rev();
            let Some(last) = lines.next() else {
                return false;
            };
            let input = if last.starts_with("  ? for shortcuts") {
                lines
                    .find(|line| !line.trim().is_empty())
                    .unwrap_or_default()
            } else {
                last
            };
            matches!(input.trim(), "›" | "› Ask Codex to do anything")
        }
        // Claude's variable Try "..." placeholder cannot be distinguished from a draft.
        Provider::Claude | Provider::Agy | Provider::Pi => false,
    }
}
