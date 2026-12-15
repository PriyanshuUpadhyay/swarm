//! Read provider input boxes and detect unsent text.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use crate::providers::Provider;

use super::prompt;

/// The text in Claude's input box, the `❯` rows right under the box's top rule, joined; an empty box
/// shows only Claude's hint text. None until the box is drawn, as while the CLI starts. Claude draws the box
/// while a turn runs too, so a drawn box is not an idle pane.
pub fn claude_composer(rows: &str) -> Option<String> {
    let lines: Vec<&str> = rows.trim_end().lines().collect();
    let rule = |line: &str| line.trim_start().starts_with('─');
    let top = (1..lines.len())
        .rev()
        .find(|&index| rule(lines[index - 1]) && lines[index].trim_start().starts_with('❯'))?;
    let text: Vec<&str> = lines[top..]
        .iter()
        .take_while(|line| !rule(line))
        .map(|line| line.trim())
        .collect();
    // Only the first marker belongs to the prompt; the next can be typed input.
    Some(text.join(" ").strip_prefix('❯')?.trim().to_string())
}

/// The text in Codex's composer: the last `›` row and the rows under it, joined. Codex draws the
/// composer under every turn. The pattern comes from Codex's source, not a real capture (todo.md).
/// None until it is drawn or while a question uses `›` as its choice cursor, even when the
/// pane clips the first choice and `prompt` cannot read the menu.
pub fn codex_composer(rows: &str) -> Option<String> {
    if super::codex_question_open(rows) {
        return None;
    }
    let lines: Vec<&str> = rows.trim_end().lines().collect();
    let top = lines
        .iter()
        .rposition(|line| line.trim_start().starts_with('›'))?;
    let text: Vec<&str> = lines[top..].iter().map(|line| line.trim()).collect();
    Some(text.join(" ").trim_start_matches('›').trim().to_string())
}

/// Retry Enter only when the visible Codex input still matches the entire unsent draft.
/// A question with no choices can be Waiting without a parsed menu.
pub fn codex_holds_draft(screen: &str, text: &str) -> bool {
    let state = super::screen_state(Provider::Codex, screen);
    !matches!(state, Some(crate::agent_state::AgentState::Waiting { .. }))
        && !super::codex_question_open(screen)
        && codex_draft_matches(codex_input_rows(screen), text)
}

fn codex_status_row(row: &str) -> bool {
    row.starts_with("? for shortcuts")
        || (row.starts_with("GPT-") && row.contains(" · "))
        || row
            .strip_suffix("% context left")
            .is_some_and(|n| n.parse::<u8>().is_ok())
}

/// Codex separates its status rows from the draft with a blank line. An unknown footer
/// stays in the comparison rather than discarding what could be a different draft.
fn codex_input_rows(screen: &str) -> &str {
    let mut rows = screen.trim_end();
    while let Some((above, row)) = rows.rsplit_once('\n') {
        if !codex_status_row(row.trim()) {
            break;
        }
        if above.trim_end_matches([' ', '\t', '\r']).ends_with('\n') {
            return above;
        }
        rows = above;
    }
    screen
}

/// Unlike holds, require the entire last input, not a substring such as a menu digit.
/// Compare row by row so a wrap can split a word without losing spaces inside a row.
fn codex_draft_matches(rows: &str, mut text: &str) -> bool {
    for row in rows.lines().rev().map(str::trim) {
        if let Some(first) = row.strip_prefix('›') {
            return !first.trim().is_empty() && first.trim() == text.trim();
        }
        let Some(rest) = text.trim_end().strip_suffix(row) else {
            return false;
        };
        text = rest;
    }
    false
}

/// True when Codex draws its input box in the bottom `ROWS` rows and no question box holds the
/// keys, so typed text and Enter reach the box. A tmux capture holds the whole scrollback, where
/// an old `›` history row would match.
pub fn codex_input_ready(rows: &str) -> bool {
    let lines: Vec<&str> = rows.trim_end().lines().collect();
    let bottom = lines[lines.len().saturating_sub(super::ROWS)..].join("\n");
    codex_composer(&bottom).is_some()
}

/// The text in AGY's input box: the `>` row and any wrapped rows between its `─` rules.
/// AGY draws its box between two full-width `─` rules above its short footer row, both while idle
/// and while a turn runs (with an optional `• ...` background-task tray bounded by one more rule
/// below the box). None until the box is drawn, or while a question, trust prompt, or picker holds
/// the screen.
pub fn agy_composer(rows: &str) -> Option<String> {
    if prompt(rows).is_some() {
        return None;
    }
    let lines: Vec<&str> = rows.trim_end().lines().collect();
    let rule = |line: &&str| line.trim_start().starts_with('─');
    let mut bottom = lines.iter().rposition(rule)?;
    // AGY draws only a short footer below its input box (or below the background-task tray under
    // it), so a rule far above the bottom belongs to history (such as above an open picker).
    if lines.len() - bottom > 4 {
        return None;
    }
    let mut top = lines[..bottom].iter().rposition(rule)?;
    let mut box_lines = &lines[top + 1..bottom];
    // When a background task runs, AGY draws a `• [HH:MM:SS] ...` tray between the box's bottom
    // rule and one extra rule above `? for shortcuts`; step up past that tray once.
    if box_lines
        .iter()
        .find(|line| !line.trim().is_empty())
        .is_some_and(|line| line.trim_start().starts_with("• "))
    {
        bottom = top;
        top = lines[..bottom].iter().rposition(rule)?;
        box_lines = &lines[top + 1..bottom];
    }
    let first = box_lines.first()?;
    let trimmed = first.trim_start();
    if !(trimmed == ">" || trimmed.starts_with("> "))
        || super::prompt::numbered_choice(first).is_some()
    {
        return None;
    }
    let text: Vec<&str> = box_lines.iter().map(|line| line.trim()).collect();
    Some(text.join(" ").trim_start_matches('>').trim().to_string())
}

/// The text in pi's input box: the rows between the last two rules, joined. Pi draws its folder
/// and model rows under the box, and while a turn runs the top rule reads `── ⠋ Working ──`.
/// None until the box is drawn, and while a question such as pi's folder trust screen sits
/// between the rules in its place.
pub fn pi_composer(rows: &str) -> Option<String> {
    if prompt(rows).is_some() {
        return None;
    }
    let lines: Vec<&str> = rows.trim_end().lines().collect();
    let rule = |line: &&str| line.trim_start().starts_with('─');
    let bottom = lines.iter().rposition(rule)?;
    let top = lines[..bottom].iter().rposition(rule)?;
    let text: Vec<&str> = lines[top + 1..bottom]
        .iter()
        .map(|line| line.trim())
        .collect();
    Some(text.join(" ").trim().to_string())
}

/// One message that pi holds for a later turn, as its screen lists it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct QueuedMessage {
    /// `steering` or `follow-up`, pi's own word for when the message joins.
    pub mode: String,
    /// The text as pi draws it, cut to one row.
    pub text: String,
}

/// The messages pi holds, read from the `Steering: ` and `Follow-up: ` rows right above the
/// last `↳ … to edit all queued messages` hint above its input box, which pi draws while it holds
/// one. pi stacks its status and extension widgets between the hint and the box, so rows may sit
/// between. A hint that the history quotes reads as a queue while no real one is drawn below it.
/// None until the box is drawn.
pub fn pi_queue(rows: &str) -> Option<Vec<QueuedMessage>> {
    let lines: Vec<&str> = rows.trim_end().lines().map(str::trim).collect();
    let rule = |line: &&str| line.starts_with('─');
    let bottom = lines.iter().rposition(rule)?;
    let top = lines[..bottom].iter().rposition(rule)?;
    let Some(hint) = lines[..top]
        .iter()
        .rposition(|line| line.starts_with("↳ ") && line.ends_with(" to edit all queued messages"))
    else {
        return Some(Vec::new());
    };
    let mut queue: Vec<QueuedMessage> = lines[..hint]
        .iter()
        .rev()
        .map_while(|line| {
            let (mode, text) = [("steering", "Steering: "), ("follow-up", "Follow-up: ")]
                .into_iter()
                .find_map(|(mode, label)| Some((mode, line.strip_prefix(label)?)))?;
            Some(QueuedMessage {
                mode: mode.into(),
                text: text.into(),
            })
        })
        .collect();
    queue.reverse();
    Some(queue)
}

/// The messages that `provider`'s CLI holds, as its screen lists them, or None when swarm cannot
/// read that CLI's queue from its screen. Claude logs its queue, and Codex and AGY draw none that
/// swarm reads.
pub fn queue(provider: Provider, rows: &str) -> Option<Vec<QueuedMessage>> {
    match provider {
        Provider::Pi => pi_queue(rows),
        Provider::Claude | Provider::Codex | Provider::Agy => None,
    }
}

/// Whether swarm can read the input box of `provider`'s CLI.
pub fn reads_composer(provider: Provider) -> bool {
    matches!(
        provider,
        Provider::Claude | Provider::Codex | Provider::Agy | Provider::Pi
    )
}

/// The text in the input box of `provider`'s CLI, or None while it is not drawn or swarm cannot
/// read that CLI's box.
pub fn composer(provider: Provider, rows: &str) -> Option<String> {
    match provider {
        Provider::Claude => claude_composer(rows),
        Provider::Codex => codex_composer(rows),
        Provider::Agy => agy_composer(rows),
        Provider::Pi => pi_composer(rows),
    }
}

/// True when the input box of `provider`'s CLI still holds `text` unsent. The box wraps a long
/// line, so the check ignores whitespace. A question on screen is never a held ring, so an Enter
/// sent for it would answer the question.
pub fn holds(provider: Provider, rows: &str, text: &str) -> bool {
    let squash = |text: &str| text.split_whitespace().collect::<String>();
    prompt(rows).is_none()
        && composer(provider, rows)
            .is_some_and(|composer| squash(&composer).contains(&squash(text)))
}
