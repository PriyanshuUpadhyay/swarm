//! Read an agent pane's bottom rows last, for states its provider's hooks cannot send or when
//! a hook report is stale or absent, and decide which report to show.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cognitive_complexity
)]

use crate::agent_state::{AgentState, Source};
use crate::providers::Provider;

/// How long a hook report is the authority over the screen, in seconds.
pub const HOOK_AUTHORITY_S: i64 = 10;
/// How long an owner's send reads as working with no newer report: the CLI picks the prompt up
/// and sends its first report a second or two later, and its screen still shows the idle prompt.
pub const SEND_HOLD_S: i64 = 5;
/// A `working` or `blocked` report older than this, in seconds, that nothing confirms is shown
/// as no report.
pub const STALE_S: i64 = 45;
/// How many bottom rows of a pane the classifier reads.
pub const ROWS: usize = 15;

mod classify;
mod codex_question;
mod composer;
mod live;
mod log_prompt;
mod pi_prompt;
mod prompt;
mod screen_prompt;
mod usage_limit;

pub use classify::{failure_detail, read_pane, screen_state};
pub use codex_question::codex_reply;
pub use composer::{
    QueuedMessage, agy_composer, claude_composer, codex_composer, codex_holds_draft,
    codex_input_ready, composer, holds, pi_composer, pi_queue, queue, reads_composer,
};
pub use live::turn_text;
pub(crate) use log_prompt::log_tail;
pub use log_prompt::{agent_prompt, question_open};
pub use pi_prompt::pi_input_text;
pub use prompt::{Prompt, codex_hook_review_open, codex_question_open, prompt, whole_prompt};
pub use screen_prompt::{screen_prompt, waits_on_owner};
pub use usage_limit::{UsageLimit, usage_limit};

/// The states a provider's hooks cannot send. Only these may let a screen read overturn a hook
/// report younger than `STALE_S`, after the `HOOK_AUTHORITY_S` window.
pub fn screen_gap(provider: Option<Provider>, screen: &AgentState) -> bool {
    matches!(
        (provider, screen),
        (
            Some(Provider::Codex),
            AgentState::Failed(_) | AgentState::Waiting { .. }
        ) | (Some(Provider::Agy), AgentState::Waiting { .. })
            | (_, AgentState::Idle)
    )
}

fn within_send_hold(sent_at: Option<i64>, now: i64) -> bool {
    sent_at.is_some_and(|sent| now - sent < SEND_HOLD_S)
}

/// Whether a send at `sent_at` shows the agent as working now: no report came after it, it is
/// younger than `SEND_HOLD_S`, and the screen shows the idle prompt or nothing. A question or a
/// failure on the screen still shows at once.
pub fn held_by_send(
    sent_at: Option<i64>,
    state_at: Option<i64>,
    screen: Option<&AgentState>,
    now: i64,
) -> bool {
    sent_at > state_at
        && within_send_hold(sent_at, now)
        && screen.is_none_or(|screen| screen == &AgentState::Idle)
}

/// Override the normal listing only for a switch, which can close the pane.
/// A retry needs time to replace the old prompt, failure or quota warning, even when
/// the send and the report share a Unix second. Claude can show a limit as working.
pub fn switch_state_override(
    state: Option<&AgentState>,
    state_at: Option<i64>,
    source: Option<Source>,
    sent_at: Option<i64>,
    screen: Option<&AgentState>,
    has_limit: bool,
    now: i64,
) -> Option<AgentState> {
    // A poll can timestamp an old warning after the send. Only a newer hook or host
    // report can end the hold early.
    if within_send_hold(sent_at, now)
        && (!is_own_report(source) || sent_at >= state_at)
        && (has_limit || matches!(screen, Some(AgentState::Idle | AgentState::Failed(_))))
    {
        return Some(AgentState::Working);
    }

    // A missed working hook can leave a previous failure in the store. After a newer
    // send, an idle prompt alone must not let that failure bypass the transcript check.
    if has_limit || !matches!(state, Some(AgentState::Failed(_))) {
        return None;
    }
    match screen {
        Some(AgentState::Failed(_)) => None,
        Some(AgentState::Idle) => (sent_at > state_at).then_some(AgentState::Idle),
        _ => Some(AgentState::Working),
    }
}

// A host report has the same authority as a hook (ADR 0070).
fn is_own_report(source: Option<Source>) -> bool {
    matches!(source, Some(Source::Hook | Source::Host))
}

pub fn fresh_own_report(source: Option<Source>, state_at: Option<i64>, now: i64) -> bool {
    is_own_report(source) && state_at.is_some_and(|at| now - at < HOOK_AUTHORITY_S)
}

/// What the listing shows for one agent, and the state to write, if any.
///
/// A hook report younger than `HOOK_AUTHORITY_S` wins, except over a Codex approval box. Until `STALE_S`, only a state in
/// `screen_gap` may replace it. Then a differing screen result is written with source `screen`.
/// An idle screen agrees with a hook's `error`, because a failed
/// turn also ends at the idle prompt, but not with an `error` the screen wrote. A `working` or `blocked` report older than `STALE_S` that the
/// screen does not confirm is shown as no report, and nothing is written for it.
pub fn resolve<'screen>(
    provider: Option<Provider>,
    state: Option<&AgentState>,
    state_at: Option<i64>,
    source: Option<Source>,
    screen: Option<&'screen AgentState>,
    now: i64,
) -> (Option<AgentState>, Option<&'screen AgentState>) {
    let age = state_at.map(|at| now - at);
    // A stored host record reaches resolve only when its read failed. A Codex approval box
    // wins at once; the PermissionRequest hook fires before its auto-reviewer.
    let codex_approval =
        provider == Some(Provider::Codex) && matches!(screen, Some(AgentState::Waiting { .. }));
    if fresh_own_report(source, state_at, now) && !codex_approval {
        return (state.cloned(), None);
    }
    if is_own_report(source)
        && age.is_some_and(|age| age <= STALE_S)
        && screen.is_some_and(|screen| !screen_gap(provider, screen))
    {
        return (state.cloned(), None);
    }
    if let Some(seen) = screen {
        // An idle prompt also follows a failure the hook reported. A failure the screen
        // itself saw lasts only while the error row shows.
        let agrees = state.is_some_and(|state| state.same_report(seen))
            || (seen == &AgentState::Idle
                && matches!(state, Some(AgentState::Failed(_)))
                && source != Some(Source::Screen));
        return if agrees {
            (state.cloned(), None)
        } else {
            (Some(seen.clone()), Some(seen))
        };
    }
    let stale = state.is_some_and(AgentState::busy) && age.is_none_or(|age| age > STALE_S);
    (state.filter(|_| !stale).cloned(), None)
}

#[cfg(test)]
macro_rules! fixture {
    ($name:literal) => {
        include_str!(concat!("../../tests/fixtures/screens/", $name, ".txt"))
    };
}

#[cfg(test)]
mod classify_tests;
#[cfg(test)]
mod composer_tests;
#[cfg(test)]
mod live_tests;
#[cfg(test)]
mod prompt_boundary_tests;
#[cfg(test)]
mod prompt_tests;
#[cfg(test)]
mod report_tests;
