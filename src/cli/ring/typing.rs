//! The owner's text typed into a pane, and pi's input box emptied.

use super::*;

/// How long `clear_box` waits for pi to show the messages that M-Up moved into its box.
const CLEAR_BOX_DEQUEUE_WAIT: std::time::Duration = std::time::Duration::from_millis(300);
/// How long `clear_box` waits after a round of keys for pi to redraw its box.
const CLEAR_BOX_REDRAW_WAIT: std::time::Duration = std::time::Duration::from_millis(50);
/// How many rounds of C-e, C-u, and BSpace `clear_box` tries before it gives up on the box.
const CLEAR_BOX_ROUNDS: usize = 40;

pub(crate) enum FlowChair {
    Missing,
    Unverified,
    Starting,
    /// `ends_stale`: the chair's host ends a stale chat, so it may be hanging up the chair.
    Ready {
        #[cfg_attr(
            not(feature = "serve"),
            expect(dead_code, reason = "read by serve flow_resume")
        )]
        ends_stale: bool,
    },
}

/// A tmux restart can reuse a pane number. A PTY can outlive a failed launch with
/// only the login shell running. Neither a stored pane nor old screen rows prove a chair.
pub(crate) fn flow_chair(
    adapter: &swarm::adapter::Adapter,
    session: &str,
    pane: &str,
    provider: Provider,
) -> CliResult<FlowChair> {
    use FlowChair::*;

    // Only a complete answer from this pane's host can authorize a relaunch.
    let list = adapter.run("list", &[("list_pane", pane)])?;
    let mut matches = list.lines().filter_map(|line| {
        let mut words = line.split_whitespace();
        (words.next()? == pane).then_some(words)
    });
    let Some(mut row) = matches.next() else {
        return Ok(Missing);
    };
    if matches.next().is_some() {
        return Ok(Unverified);
    }

    let command = row.next().unwrap_or_default();
    let marker = row.next_back().unwrap_or_default();
    let ends_stale = row.any(|word| word == crate::cli::pty_host::ENDS_STALE);
    let hosted = pane.starts_with(&format!("pty:{session}:"));

    if pane.starts_with('%') {
        // tmux sees the swarm pty wrapper, or the provider executable for a bare CLI.
        if marker != format!("session=swarm_{session}_orchestrator")
            || !(command == provider.id() || matches!(command, "swarm" | "node"))
        {
            return Ok(Unverified);
        }
    } else if hosted {
        // Older hosts marked busy chairs as chair=acp and cannot guard the write.
        if marker == "chair=idle-acp" && provider == Provider::Agy {
            return Ok(Ready { ends_stale });
        }

        if marker != "chair=pty" {
            return Ok(Unverified);
        }
    } else {
        return Ok(Unverified);
    }

    let Some(rows) = adapter.screen(&[("pane", pane)], PANE_READ_TIMEOUT) else {
        return Ok(Unverified);
    };
    if swarm::screen::prompt(&rows).is_some()
        || (provider == Provider::Codex && codex_question(&rows, &rows).is_some())
    {
        return Ok(Unverified);
    }

    let Some(held) = swarm::screen::composer(provider, &rows) else {
        return Ok(Starting);
    };
    if (matches!(provider, Provider::Pi | Provider::Agy) && !held.is_empty())
        || (provider == Provider::Codex && !swarm::screen::codex_input_ready(&rows))
    {
        return Ok(Unverified);
    }
    Ok(Ready { ends_stale })
}

/// Type the owner's `text` into `agent_id`'s `pane`, for `swarm type`. A CLI that is still
/// starting loses text typed before its input box is drawn, or keeps it unsent in the box, so as a
/// ring does, the text waits for a box that swarm can read, and Enter is pressed again while the
/// box still holds it. A CLI whose box was already drawn takes the text and its Enter, so the
/// owner's send to it returns at once.
pub(crate) fn type_text(
    connection: &rusqlite::Connection,
    adapter: &swarm::adapter::Adapter,
    root: &std::path::Path,
    session_id: &str,
    agent_id: &str,
    pane: &str,
    text: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    const QUESTION: &str = "swarm: the agent shows a question; answer it first";
    if let Some((state, prompt)) = crate::cli::pty_host::acp_status(pane) {
        // ACP reports native dialogs only. A unified question is live on disk even
        // before its host records the block in the store.
        let (blocked, _) = stored_wait_and_log(connection, session_id, agent_id)?;
        if blocked
            || prompt.is_some()
            || matches!(state, AgentState::Waiting { .. })
            || swarm::question::active_by_agent(root, session_id)?.contains_key(agent_id)
        {
            return Err(QUESTION.into());
        }
        adapter.run("ring", &[("pane", pane), ("text", text)])?;
        return Ok(());
    }

    let provider = swarm::store::provider_of(connection, session_id, agent_id)?
        .filter(|provider| swarm::screen::reads_composer(*provider));
    type_in_box(adapter, root, pane, text, provider, |rows| {
        let stored = stored_wait_and_log(connection, session_id, agent_id)?;
        if swarm::screen::prompt(rows).is_some()
            || waits_on_question(stored, adapter, provider, pane, Proof::Wait, || {
                rows.to_owned()
            })
        {
            return Err(QUESTION.into());
        }
        Ok(())
    })
}

/// Only `swarm answer` has validated the owner's choice against the open Codex log question.
/// Its reply still needs a live input box, not a dialog that would take Enter.
pub(crate) fn type_codex_reply(
    adapter: &swarm::adapter::Adapter,
    root: &std::path::Path,
    pane: &str,
    text: &str,
) -> CliResult {
    type_in_box(adapter, root, pane, text, Some(Provider::Codex), |rows| {
        if !swarm::screen::codex_input_ready(rows) {
            return Err("swarm: the Codex input box is no longer on screen".into());
        }
        Ok(())
    })
}

fn type_in_box(
    adapter: &swarm::adapter::Adapter,
    root: &std::path::Path,
    pane: &str,
    text: &str,
    provider: Option<Provider>,
    check: impl Fn(&str) -> CliResult,
) -> CliResult {
    let (input, rows) = provider
        .map(|p| wait_for_input_box(p, adapter, pane))
        .unwrap_or((InputBox::Delayed, String::new()));

    let started = match input {
        InputBox::HookReview => {
            return Err("swarm: not sent. Answer the Codex hook review, then resend.".into());
        }
        InputBox::Question => {
            return Err("swarm: not sent. Answer the Codex question, then resend.".into());
        }
        InputBox::TimedOut if provider == Some(Provider::Codex) => {
            return Err("swarm: not sent. Timed out waiting for Codex input. Resend.".into());
        }
        InputBox::Ready => true,
        InputBox::Delayed | InputBox::TimedOut => false,
    };

    if provider == Some(Provider::Pi) {
        let checked = || {
            let rows = capture_rows(adapter, pane);
            check(&rows)?;
            Ok(rows)
        };

        // A ring that pi kept unsent is swarm's own text, so Enter sends it before the owner's.
        let rows = send_held_ring(adapter, root, pane, checked()?, &checked)?;
        // pi puts its queued messages back in its box on a stop, and the text would join them. An
        // unread box types as before.
        if swarm::screen::composer(Provider::Pi, &rows).is_some_and(|held| !held.is_empty()) {
            return Err("swarm: pi's input box holds text, and this send would join it".into());
        }
    } else {
        check(&rows)?;
    }

    adapter.run("ring", &[("pane", pane), ("text", text)])?;
    let Some(provider) = provider.filter(|_| !started && adapter.key.is_some()) else {
        return Ok(());
    };
    retry_enter(adapter, pane, text, provider, check)
}

fn retry_enter(
    adapter: &swarm::adapter::Adapter,
    pane: &str,
    text: &str,
    provider: Provider,
    check: impl Fn(&str) -> CliResult,
) -> CliResult {
    let enter = || adapter.run("key", &[("pane", pane), ("key", "Enter")]);
    for _ in 0..RING_ENTER_RETRIES {
        // Test adapters redraw synchronously when the verb runs.
        #[cfg(not(test))]
        std::thread::sleep(RING_POLL);
        let rows = capture_rows(adapter, pane);

        if !swarm::screen::holds(provider, &rows, text) {
            // A clipped capture can lose the box without the draft ever leaving it.
            if provider == Provider::Codex
                && (!swarm::screen::codex_input_ready(&rows)
                    || codex_question(&rows, &rows).is_some())
            {
                return Err(crate::SendUnconfirmed.into());
            }
            break;
        }

        if provider == Provider::Codex {
            // The first Enter may have sent the text. A definite failure can trigger a replay.
            check(&rows).map_err(|_| crate::SendUnconfirmed)?;
            let screen = screen_of(adapter, &[("pane", pane)], &rows);
            if !codex_retry_safe(screen.as_deref(), text) {
                return Err(crate::SendUnconfirmed.into());
            }
            enter().map_err(|_| crate::SendUnconfirmed)?;
            continue;
        }

        check(&rows).map_err(|error| {
            format!("{error}. The input box still holds the text. Check it before sending again.")
        })?;
        enter()?;
    }
    Ok(())
}

/// While pi's box holds only the ring text, press Enter, up to `RING_ENTER_RETRIES` times, and
/// return the last rows read. A box with other text is left as it is.
fn send_held_ring(
    adapter: &swarm::adapter::Adapter,
    root: &std::path::Path,
    pane: &str,
    mut rows: String,
    read: &impl Fn() -> CliResult<String>,
) -> CliResult<String> {
    let squash = |text: &str| text.split_whitespace().collect::<String>();
    let ring = squash(&ring_text(root));
    for _ in 0..RING_ENTER_RETRIES {
        let only_ring =
            swarm::screen::composer(Provider::Pi, &rows).is_some_and(|held| squash(&held) == ring);
        if !only_ring || adapter.key.is_none() {
            break;
        }
        adapter.run("key", &[("pane", pane), ("key", "Enter")])?;
        std::thread::sleep(RING_POLL);
        rows = read()?;
    }
    Ok(rows)
}

/// Empty pi's input box in `pane`, for `swarm clear-box`. With `dequeue`, M-Up first puts pi's
/// queued messages in the box, as pi's own Alt+Up does. Each round of C-e, C-u, and BSpace takes
/// one line; Escape and C-c would stop pi's turn. The box is read before each round, so an unread
/// box is never cleared blind. Returns "empty" when the box held nothing, else "cleared" and the
/// text it held, which a message that pi took just before M-Up is not in.
pub(crate) fn clear_box(
    adapter: &swarm::adapter::Adapter,
    pane: &str,
    dequeue: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let key = |key: &str| adapter.run("key", &[("pane", pane), ("key", key)]);
    if dequeue {
        key("M-Up")?;
        std::thread::sleep(CLEAR_BOX_DEQUEUE_WAIT);
    }
    let mut first = None;
    for round in 0..=CLEAR_BOX_ROUNDS {
        let rows = adapter
            .capture_within(&[("pane", pane)], PANE_READ_TIMEOUT)
            .unwrap_or_default();
        match swarm::screen::composer(Provider::Pi, &rows) {
            None => return Err("swarm: pi's input box could not be read".into()),
            Some(held) if held.is_empty() => {
                return Ok(first.map_or("empty".into(), |held| format!("cleared\n{held}")));
            }
            Some(_) if round == CLEAR_BOX_ROUNDS => break,
            Some(held) => {
                first.get_or_insert(held);
            }
        }
        for name in ["C-e", "C-u", "BSpace"] {
            key(name)?;
        }
        std::thread::sleep(CLEAR_BOX_REDRAW_WAIT);
    }
    Err(format!("swarm: pi's input box still holds text after {CLEAR_BOX_ROUNDS} rounds").into())
}
