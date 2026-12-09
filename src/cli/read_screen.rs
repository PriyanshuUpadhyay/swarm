//! CLI read screen.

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
    if let Some((acp_state, prompt)) = super::pty_host::acp_status(pane) {
        return Some(((acp_state, prompt, None), None));
    }
    let captured = std::cell::OnceCell::new();
    let rows = || captured.get_or_init(|| adapter.capture_within(&[("pane", pane)], SCREEN_READ));
    let capture = || rows().clone();
    let output = adapter.screen(&[("pane", pane)], SCREEN_READ)?;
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
        swarm::screen::waits_on_owner(provider, state, screen)
            .then(&capture)
            .flatten()
            .and_then(|rows| swarm::screen::screen_prompt(&rows))
    })
}
