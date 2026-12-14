//! CLI read screen.

use sha2::Digest;
use std::sync::LazyLock;
use swarm::agent_state::AgentState;
use swarm::providers::Provider;

/// A pane's state, question and queue, read from the screen (ADR 0021, ADR 0130).
pub(crate) type ScreenRead = (
    AgentState,
    Option<swarm::screen::Prompt>,
    Option<Vec<swarm::screen::QueuedMessage>>,
);
pub(crate) type ListingScreen = (ScreenRead, Option<swarm::screen::UsageLimit>);

/// How long one screen or capture read may take. A test's stand-in shell starts slowly on a
/// loaded Mac; the listing's own deadline still caps the read.
const SCREEN_READ: std::time::Duration =
    std::time::Duration::from_millis(if cfg!(test) { 10_000 } else { 300 });

pub(super) const VISIBLE_ID_PREFIX: &str = "visible:";

static TMUX_SWARM: LazyLock<Option<swarm::adapter::Adapter>> = LazyLock::new(|| {
    let name = "tmux-swarm";
    swarm::adapter::parse(name, swarm::adapter::shipped(name)?).ok()
});

/// The listing's screen check of one live pane: None when the `screen` verb or its read fails.
/// `state` is the agent's stored state, which decides whether a question Swarm cannot read gets
/// a screen card.
pub(crate) fn read_screen(
    adapter: &swarm::adapter::Adapter,
    pane: &str,
    provider: Option<Provider>,
    log: Option<&str>,
    state: Option<&AgentState>,
) -> Option<ScreenRead> {
    read_screen_inner(adapter, pane, provider, log, state, false).map(|(read, _)| read)
}

pub(crate) fn read_listing_screen(
    adapter: &swarm::adapter::Adapter,
    pane: &str,
    provider: Option<Provider>,
    log: Option<&str>,
    state: Option<&AgentState>,
) -> Option<ListingScreen> {
    read_screen_inner(adapter, pane, provider, log, state, true)
}

fn remaining_timeout(
    adapter: &swarm::adapter::Adapter,
    shares: u32,
) -> Option<std::time::Duration> {
    let timeout = adapter.deadline.map_or(SCREEN_READ, |deadline| {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        (left / shares).min(SCREEN_READ)
    });
    (!timeout.is_zero()).then_some(timeout)
}

fn read_screen_inner(
    adapter: &swarm::adapter::Adapter,
    pane: &str,
    provider: Option<Provider>,
    log: Option<&str>,
    state: Option<&AgentState>,
    read_limit: bool,
) -> Option<ListingScreen> {
    // ACP-backed AGY panes report structured state and prompts directly from `swarm pty host`
    // without reading terminal rows (ADR 0184).
    if let Some(timeout) = remaining_timeout(adapter, 1)
        && let Some((acp_state, prompt)) = super::pty_host::acp_status_within(pane, timeout)
    {
        return Some(((acp_state, prompt, None), None));
    }

    // Each deployed verb overrides only itself. Bypass the shell only for an unchanged verb.
    let shipped = TMUX_SWARM
        .as_ref()
        .filter(|base| pane.starts_with("pty:") && adapter.name == base.name);
    let direct_screen =
        shipped.is_some_and(|base| base.screen.is_some() && adapter.screen == base.screen);
    let direct_capture = shipped.is_some_and(|base| adapter.capture == base.capture);
    let output = if direct_screen {
        super::pty_host::pty_screen(pane, remaining_timeout(adapter, 1)?)?
    } else {
        adapter.screen(&[("pane", pane)], SCREEN_READ)?
    };

    let captured = std::cell::OnceCell::new();
    let rows = || {
        captured.get_or_init(|| {
            // History is optional. Leave half the remaining session time to publish the card.
            let timeout = remaining_timeout(adapter, 2)?;
            if direct_capture {
                super::pty_host::pty_capture(pane, timeout)
            } else {
                adapter.capture_within(&[("pane", pane)], timeout)
            }
        })
    };
    let capture = || rows().clone();

    let seen = swarm::screen::read_pane(provider, &output);
    let prompt = owner_prompt(provider, state, &output, capture, log);
    let read = prompt.as_ref().is_some_and(|prompt| !prompt.screen);
    let state = match seen {
        _ if matches!(provider, Some(Provider::Claude | Provider::Agy)) && read => {
            AgentState::waiting(None)
        }
        Some(found) => found,
        // A screen card shows that the agent waits on the owner, also on a screen whose state
        // the reader does not know.
        None if prompt.as_ref().is_some_and(|prompt| prompt.screen) => AgentState::waiting(None),
        None => return None,
    };

    let queue = provider.and_then(|provider| swarm::screen::queue(provider, &output));
    let usage_limit = provider.and_then(|provider| {
        if !read_limit || prompt.is_some() || matches!(state, AgentState::Waiting { .. }) {
            return None;
        }
        swarm::screen::usage_limit(provider, &output)
    });
    Some(((state, prompt, queue), usage_limit))
}

/// The question an agent shows the owner: read as choices, or else a screen card when the agent
/// waits on the owner (ADR 0159). The listing, the HUD inbox, and `swarm answer` all use this, so
/// an answer proves it saw the same card.
pub(crate) fn owner_prompt(
    provider: Option<Provider>,
    state: Option<&AgentState>,
    screen: &str,
    capture: impl Fn() -> Option<String>,
    log: Option<&str>,
) -> Option<swarm::screen::Prompt> {
    let choices =
        swarm::screen::agent_prompt(provider, screen, &capture, log.map(std::path::Path::new));

    choices.or_else(|| {
        // The screen can show a wait before any hook reports it, such as a folder trust
        // question at launch.
        let seen = swarm::screen::read_pane(provider, screen);
        let state = seen
            .as_ref()
            .filter(|seen| matches!(seen, AgentState::Waiting { .. }))
            .or(state);
        if !swarm::screen::waits_on_owner(provider, state, screen) {
            return None;
        }
        if let Some(rows) = capture() {
            return swarm::screen::screen_prompt(&rows);
        }

        // A visible-only Claude permission card would lose its request nonce (ADR 0121).
        if provider != Some(Provider::Codex) {
            return None;
        }

        // Without history, bind the answer to the exact visible screen, including digits.
        let mut card = swarm::screen::screen_prompt(screen)?;
        card.id = format!("{VISIBLE_ID_PREFIX}{:x}", sha2::Sha256::digest(screen));
        Some(card)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, Write};
    use std::os::unix::net::UnixListener;
    use std::time::{Duration, Instant};

    #[test]
    fn owner_prompt_falls_back_to_visible_screen_when_capture_is_unavailable() {
        let waiting = AgentState::waiting(None);
        let without_history =
            |provider, screen| owner_prompt(Some(provider), Some(&waiting), screen, || None, None);
        let screen = include_str!("../../tests/fixtures/screens/codex-trust.txt");
        let prompt = without_history(Provider::Codex, screen)
            .expect("visible screen should still produce a screen card when capture fails");
        assert!(prompt.screen);
        assert!(prompt.question.contains("Folder access"));

        let permission = include_str!("../../tests/fixtures/screens/claude-waiting.txt");
        let (_, cut) = permission.split_once('\n').unwrap();
        assert!(without_history(Provider::Claude, cut).is_none());
    }

    fn serve_pty_reads(listener: UnixListener, deadline: Instant) {
        listener.set_nonblocking(true).unwrap();
        let hooks = include_str!("../../tests/fixtures/screens/codex-hooks-review.txt");
        let mut replies = [
            ("status", ""),
            ("screen", hooks),
            ("status", ""),
            ("screen", "visible rows"),
            ("status", ""),
            ("capture", "socket capture"),
        ]
        .into_iter();

        while !replies.as_slice().is_empty() {
            assert!(Instant::now() < deadline, "missing PTY request");
            let mut stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(1));
                    continue;
                }
                Err(e) => panic!("accept: {e}"),
            };
            stream.set_nonblocking(false).unwrap();
            let left = Some(deadline.saturating_duration_since(Instant::now()));
            stream.set_read_timeout(left).unwrap();
            stream.set_write_timeout(left).unwrap();

            // A concurrent host startup probes sockets by connecting and closing immediately.
            let mut line = String::new();
            let mut reader = std::io::BufReader::new(&stream);
            if reader.read_line(&mut line).unwrap() == 0 {
                continue;
            }
            let req: serde_json::Value = serde_json::from_str(&line).unwrap();

            // Concurrent `pty list` probes every socket in this user's directory.
            let out = if req["op"] == "list" {
                ""
            } else {
                let (op, out) = replies.next().unwrap();
                assert_eq!(req["op"], op);
                out
            };

            let reply = serde_json::json!({"ok": true, "out": out});
            writeln!(stream, "{reply}").unwrap();
        }
    }

    #[test]
    fn read_listing_screen_reads_only_shipped_pty_verbs_over_socket() {
        let session = uuid::Uuid::now_v7().to_string();
        let pane = format!("pty:{session}:7");
        super::super::pty_host::socket_dir().unwrap();
        // SAFETY: getuid cannot fail.
        let uid = unsafe { libc::getuid() };
        let socket = swarm::bus::pty_socket_of(&session, uid).unwrap();
        let listener = UnixListener::bind(&socket).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        let server = std::thread::spawn(move || serve_pty_reads(listener, deadline));
        let name = "tmux-swarm";
        let config = swarm::adapter::shipped(name).unwrap();
        let mut adapter = swarm::adapter::parse(name, config).unwrap();

        // An already-expired deadline must not issue a socket read (R1).
        adapter.deadline = Some(Instant::now() - Duration::from_millis(1));
        assert!(read_listing_screen(&adapter, &pane, Some(Provider::Codex), None, None).is_none());

        adapter.deadline = Some(deadline);
        let read = read_listing_screen(&adapter, &pane, Some(Provider::Codex), None, None)
            .expect("should read pty pane directly over its host socket");
        assert_eq!((read.0).0, AgentState::waiting(None));
        assert_eq!(
            (read.0).1.as_ref().map(|p| p.choices.as_slice()),
            Some(
                &[
                    "Review hooks".to_string(),
                    "Trust all and continue".to_string(),
                    "Continue without trusting (hooks won't run)".to_string(),
                ][..]
            )
        );

        // A comment in one override must not bypass it or disable the other direct read.
        let card = |adapter: &swarm::adapter::Adapter| {
            let ((_, prompt, _), _) = read_listing_screen(
                adapter,
                &pane,
                Some(Provider::Codex),
                None,
                Some(&AgentState::waiting(None)),
            )
            .unwrap();
            prompt.unwrap().question
        };

        let mut custom_capture = adapter.clone();
        custom_capture.capture = "printf 'custom capture' # pty capture".into();
        assert_eq!(card(&custom_capture), "custom capture");
        adapter.screen = Some("printf 'custom screen' # pty screen".into());
        assert_eq!(card(&adapter), "socket capture");

        server.join().unwrap();
        std::fs::remove_file(&socket).unwrap();
    }
}
