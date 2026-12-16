//! Classify provider screen rows and read pane status.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use crate::agent_state::AgentState;
use crate::providers::Provider;

use super::{ROWS, pi_composer, prompt};

pub(super) const CLAUDE_SPINNERS: &[char] = &['*', '·', '✢', '✳', '✶', '✻', '✽'];

/// Claude's input and echoed messages start with ❯ and can quote the interrupt hint.
pub(super) fn claude_working_status(lines: &[&str]) -> bool {
    lines.iter().any(|line| {
        let line = line.trim_start();
        (line.starts_with(CLAUDE_SPINNERS) && line.contains('…'))
            || (!line.starts_with('❯') && line.to_ascii_lowercase().contains("esc to interrupt"))
    })
}

/// True for a numbered choice row such as `❯ 1. Yes` or `  2. No`, after an optional marker.
fn is_option(line: &str, marker: char) -> bool {
    let rest = line.trim_start().trim_start_matches(marker).trim_start();
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    digits > 0 && rest[digits..].starts_with('.')
}

/// An approval prompt below its last question row: a footer row, or, where the provider's prompt
/// can lack one (`choices`), a list of at least two numbered choice rows. Returns the question row's index. One numbered
/// row alone is a draft on the input line, not a choice list.
fn approval_block(
    lines: &[&str],
    questions: &[&str],
    footers: &[&str],
    choices: Option<char>,
) -> Option<usize> {
    let question = lines.iter().rposition(|line| {
        let line = line.to_lowercase();
        questions.iter().any(|question| line.contains(question))
    })?;
    let below = &lines[question..];
    let footer = below.iter().any(|line| {
        let line = line.to_lowercase();
        footers.iter().any(|footer| line.contains(footer))
    });
    let list = choices
        .is_some_and(|marker| below.iter().filter(|line| is_option(line, marker)).count() >= 2);
    (footer || list).then_some(question)
}

/// Waiting when an approval block (the question row it returns) shows and no idle input prompt
/// follows that row, so a question that is only text in a finished answer, with the idle prompt
/// below it, does not count.
fn approval(block: Option<usize>, lines: &[&str], idle: impl Fn(usize) -> bool) -> bool {
    block.is_some_and(|question| !(question + 1..lines.len()).any(idle))
}

/// The state the bottom rows of a pane show, or None when they show no prompt that needs the
/// user, no turn in progress, and no idle input prompt.
pub fn screen_state(provider: Provider, rows: &str) -> Option<AgentState> {
    // A folder trust or a question waits on the user as an approval does.
    if prompt(rows).is_some() {
        return Some(AgentState::waiting(None));
    }
    let lines: Vec<&str> = rows.trim_end().lines().collect();
    let lines = &lines[lines.len().saturating_sub(ROWS)..];
    let lower = lines.join("\n").to_lowercase();
    let has = |needles: &[&str]| needles.iter().any(|needle| lower.contains(needle));
    match provider {
        Provider::Claude => {
            // The input line sits right under the prompt box's top rule.
            let idle_at = |index: usize| {
                index > 0
                    && lines[index - 1].trim_start().starts_with('─')
                    && lines[index].trim_start().starts_with('❯')
            };
            let questions = ["do you want to", "waiting for permission"];
            let block = approval_block(lines, &questions, &["esc to cancel"], Some('❯'));
            if approval(block, lines, idle_at) {
                return Some(AgentState::waiting(None));
            }
            if claude_working_status(lines) {
                return Some(AgentState::Working);
            }
            (0..lines.len()).any(idle_at).then(|| {
                if writing(rows, '❯', Provider::Claude) {
                    AgentState::Working
                } else {
                    AgentState::Idle
                }
            })
        }
        Provider::Codex => {
            let questions = ["would you like to", "to submit answer"];
            // A request for input has its footer on the question row itself.
            let footers = ["press enter to confirm", "to submit answer"];
            // Every Codex approval ends with its footer (codex-rs `approval_modal_exec` snapshot:
            // "Press enter to confirm or esc to cancel"), so a numbered list alone is only text.
            let block = approval_block(lines, &questions, &footers, None);
            // A numbered row is a choice only inside a real approval block; otherwise it is a
            // draft on the composer line.
            let idle_at = |index: usize| {
                lines[index].trim_start().starts_with('›')
                    && !(block.is_some_and(|question| index > question)
                        && is_option(lines[index], '›'))
            };
            if approval(block, lines, idle_at) {
                return Some(AgentState::waiting(None));
            }
            if has(&["esc to interr", "• working ("]) {
                return Some(AgentState::Working);
            }
            if !(0..lines.len()).any(idle_at) {
                return None;
            }
            Some(if codex_failure(lines).is_some() {
                AgentState::Failed(None)
            } else if writing(rows, '›', Provider::Codex) {
                AgentState::Working
            } else {
                AgentState::Idle
            })
        }
        Provider::Agy => {
            if has(&["requesting permission for:"])
                && has(&["do you want to proceed?", "tab amend", "edit command"])
            {
                return Some(AgentState::waiting(None));
            }
            let spinner = lines.iter().any(|line| {
                let mut chars = line.trim_start().chars();
                chars
                    .next()
                    .is_some_and(|c| ('\u{2800}'..='\u{28FF}').contains(&c))
                    && chars.next() == Some(' ')
            });
            if spinner {
                return Some(AgentState::Working);
            }
            // Only count AGY as idle when its input box is drawn, so an unrecognized dialog or
            // multi-select screen never overturns Waiting to Idle.
            super::agy_composer(rows).map(|_| AgentState::Idle)
        }
        Provider::Pi => {
            if super::pi_prompt::pi_dialog(rows) {
                return Some(AgentState::waiting(None));
            }
            // While a turn runs, the top rule of pi's input box carries a spinner:
            // `── ⠋ Working ──`.
            pi_composer(rows)?;
            let spinner = lines.iter().any(|line| {
                line.trim_start().starts_with('─')
                    && line.chars().any(|c| ('\u{2800}'..='\u{28FF}').contains(&c))
            });
            Some(if spinner {
                AgentState::Working
            } else {
                AgentState::Idle
            })
        }
    }
}

/// The message of a failed turn that the bottom rows show, for the state's detail.
pub fn failure_detail(provider: Provider, rows: &str) -> Option<String> {
    let lines: Vec<&str> = rows.trim_end().lines().collect();
    let lines = &lines[lines.len().saturating_sub(ROWS)..];
    match provider {
        Provider::Codex => codex_failure(lines),
        Provider::Claude | Provider::Agy | Provider::Pi => None,
    }
}

/// Claude and Codex hide their working row while they write the answer, so the idle input line
/// shows under it. Each ends a turn with a row of its own (`live::ended`), and Codex a failed or
/// stopped one with a `■` row, so text under the latest echo of a sent message with neither row
/// is a turn still running. Reads the whole screen, because the echo is above the bottom rows.
/// ponytail: a CLI version with no end row reads as working once the hook report goes stale;
/// check the end rows again on a Claude or Codex upgrade.
fn writing(rows: &str, mark: char, provider: Provider) -> bool {
    let lines: Vec<&str> = rows.trim_end().lines().collect();
    let Some(input) = lines
        .iter()
        .rposition(|line| line.trim_start().starts_with(mark))
    else {
        return false;
    };
    // An approval's cursor row starts with the same mark, but it is a choice, not a message.
    let Some(echo) = lines[..input]
        .iter()
        .rposition(|line| line.starts_with(mark) && !is_option(line, mark))
    else {
        return false;
    };
    let turn = &lines[echo + 1..input];
    turn.iter().any(|line| !line.trim().is_empty())
        && !turn
            .iter()
            .any(|line| super::live::ended(provider, line) || line.trim_start().starts_with('■'))
}

/// Codex ends a failed turn with a red `■ message` row (codex-rs `new_error_event`). It counts
/// only when no agent (`•`) or user (`›`) row follows it before the idle composer.
fn codex_failure(lines: &[&str]) -> Option<String> {
    let error = lines
        .iter()
        .rposition(|line| line.trim_start().starts_with("■ "))?;
    let composer = lines
        .iter()
        .rposition(|line| line.trim_start().starts_with('›'))?;
    if error > composer {
        return None;
    }
    let later = lines[error + 1..composer]
        .iter()
        .any(|line| line.trim_start().starts_with(['•', '›']));
    let message = lines[error].trim_start().trim_start_matches("■ ").trim();
    // The owner's own stop draws the same red row, and it is no failure.
    (!later && !message.starts_with("Conversation interrupted")).then(|| message.to_string())
}

/// What one screen read shows, with a failure's message.
pub fn read_pane(provider: Option<Provider>, screen: &str) -> Option<AgentState> {
    let provider = provider?;
    let state = screen_state(provider, screen)?;
    if matches!(state, AgentState::Failed(_)) {
        return Some(AgentState::Failed(failure_detail(provider, screen)));
    }
    Some(state)
}
