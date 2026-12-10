//! Read a pane question with the agent's recorded log as a fallback.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use crate::providers::Provider;

use super::prompt::{CURSORS, PROMPT_FOOTERS, ROWS_BELOW_FOOTER, numbered_choice, prompt_id};
use super::{Prompt, whole_prompt};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

const LOG_TAIL_BYTES: u64 = 256 * 1024;

/// Whether the pane shows a question or a Pi dialog, readable or not. Such a dialog takes Enter
/// as its answer, so text and Enter typed into it would choose for the owner.
pub fn question_open(
    provider: Option<Provider>,
    screen: &str,
    history: impl FnOnce() -> Option<String>,
    log: Option<&Path>,
) -> bool {
    (provider == Some(Provider::Pi) && super::pi_prompt::pi_dialog(screen))
        || agent_prompt(provider, screen, history, log).is_some()
}

/// The screen proves the question is live; the log fills text lost above the pane's top row.
pub fn agent_prompt(
    provider: Option<Provider>,
    screen: &str,
    history: impl FnOnce() -> Option<String>,
    log: Option<&Path>,
) -> Option<Prompt> {
    if provider == Some(Provider::Pi) && super::pi_prompt::pi_dialog(screen) {
        return super::pi_prompt::pi_prompt(screen, log);
    }
    if let Some(found) = whole_prompt(screen, history) {
        return Some(found);
    }
    if provider == Some(Provider::Codex) {
        return super::codex_question::open_question(log?);
    }
    if provider == Some(Provider::Agy) {
        return agy_prompt(screen, log?);
    }
    if provider != Some(Provider::Claude) {
        return None;
    }
    let tail = visible_tail(screen)?;
    let (tail, cursor) = (tail.choices, tail.cursor);
    let questions = open_questions(log?)?;
    let mut matches = questions.into_iter().filter_map(|question| {
        let mut choices: Vec<String> = question.options.iter().map(|o| o.label.clone()).collect();
        choices.extend(["Type something.".into(), "Chat about this".into()]);
        if question.question.trim().is_empty()
            || choices.iter().any(|choice| choice.trim().is_empty())
            || tail.last()?.number != choices.len()
            || !tail.iter().all(|item| {
                choices
                    .get(item.number - 1)
                    .is_some_and(|choice| choice == item.label)
            })
        {
            return None;
        }
        let mut details: Vec<String> = question
            .options
            .into_iter()
            .map(|option| {
                option
                    .description
                    .as_str()
                    .unwrap_or_default()
                    .trim()
                    .to_string()
            })
            .collect();
        details.extend([String::new(), String::new()]);
        let id = prompt_id(&question.question, &choices);
        Some(Prompt {
            question: question.question,
            choices,
            details,
            numbered: true,
            cursor,
            id,
            cut: false,
            reply: None,
            input: false,
            screen: false,
            multi_select: false,
            questions: Vec::new(),
        })
    });
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

struct VisibleChoice<'a> {
    number: usize,
    label: &'a str,
    full: String,
}

struct VisibleTail<'a> {
    choices: Vec<VisibleChoice<'a>>,
    cursor: usize,
    multi_select: bool,
}

fn visible_tail(screen: &str) -> Option<VisibleTail<'_>> {
    let lines: Vec<&str> = screen.trim_end().lines().collect();
    let mut below = 0;
    for footer in (0..lines.len()).rev() {
        let line = lines[footer].trim_start();
        if below > ROWS_BELOW_FOOTER || line.starts_with(CURSORS) {
            return None;
        }
        let lower = line.to_lowercase();
        // AGY's status row also says "esc to cancel", so try each footer candidate near the bottom.
        if PROMPT_FOOTERS.iter().any(|hint| lower.contains(hint))
            && let Some((choices, cursor)) =
                visible_choices(&lines, footer, lower.contains("↑/↓ navigate"))
        {
            let multi_select = lower.contains("space toggle") && lower.contains("enter submit");
            return Some(VisibleTail {
                choices,
                cursor,
                multi_select,
            });
        }
        if !line.is_empty() {
            below += 1;
        }
    }
    None
}

fn choice_continuation(
    lines: &[&str],
    label: &str,
    column: usize,
    allow_unindented_wrap: bool,
) -> Option<String> {
    let mut parts = vec![label];
    for line in lines {
        let text = line.trim();
        if text.is_empty() || text.starts_with('─') {
            continue;
        }
        let indent = line.chars().count() - line.trim_start().chars().count();
        if indent < column && (!allow_unindented_wrap || text.starts_with(CURSORS)) {
            return None;
        }
        parts.push(text);
    }
    Some(parts.join(" "))
}

fn visible_choices<'a>(
    lines: &[&'a str],
    footer: usize,
    allow_unindented_wrap: bool,
) -> Option<(Vec<VisibleChoice<'a>>, usize)> {
    let last = (0..footer)
        .rev()
        .find(|&row| !lines[row].trim().is_empty())?;
    let last_choice = (last.saturating_sub(3)..=last)
        .rev()
        .find(|&row| numbered_choice(lines[row]).is_some())?;
    let (mut number, _, _) = numbered_choice(lines[last_choice])?;
    let mut rows = vec![last_choice];
    for row in (0..last_choice).rev() {
        if number == 1 {
            break;
        }
        if let Some((previous, _, _)) = numbered_choice(lines[row]) {
            if previous.checked_add(1) != Some(number) {
                return None;
            }
            rows.push(row);
            number = previous;
        }
    }
    rows.reverse();
    let mut cursor = 0;
    let mut tail = Vec::new();
    for (&row, end) in rows
        .iter()
        .zip(rows.iter().skip(1).copied().chain([footer]))
    {
        let (number, label, column) = numbered_choice(lines[row])?;
        if number == 0 {
            return None;
        }
        let full = choice_continuation(&lines[row + 1..end], label, column, allow_unindented_wrap)?;
        if lines[row].trim_start().starts_with(CURSORS) {
            cursor = number - 1;
        }
        tail.push(VisibleChoice {
            number,
            label,
            full,
        });
    }
    Some((tail, cursor))
}

#[derive(serde::Deserialize)]
struct Question {
    question: String,
    options: Vec<Choice>,
}

#[derive(serde::Deserialize)]
struct Choice {
    label: String,
    #[serde(default)]
    description: serde_json::Value,
}

fn open_questions(path: &Path) -> Option<Vec<Question>> {
    let tail = log_tail(path)?;
    let mut answered = std::collections::HashSet::new();
    for line in tail.rsplit(|&byte| byte == b'\n') {
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        let Some(blocks) = record["message"]["content"].as_array() else {
            continue;
        };
        for block in blocks.iter().rev() {
            if record["type"] == "user" && block["type"] == "tool_result" {
                if let Some(id) = block["tool_use_id"].as_str() {
                    answered.insert(id.to_string());
                }
            } else if record["type"] == "assistant"
                && block["type"] == "tool_use"
                && block["name"] == "AskUserQuestion"
                && let Some(id) = block["id"].as_str().filter(|id| !id.is_empty())
                && !answered.contains(id)
            {
                return serde_json::from_value(block["input"]["questions"].clone()).ok();
            }
        }
    }
    None
}

#[derive(serde::Deserialize)]
struct AgyQuestion {
    question: String,
    options: Vec<String>,
    #[serde(default)]
    is_multi_select: bool,
}

fn checkbox_prefix(label: &str) -> Option<&'static str> {
    ["[ ] ", "[x] ", "[X] ", "[✓] "]
        .iter()
        .copied()
        .find(|prefix| label.starts_with(prefix))
}

fn strip_checkbox(label: &str) -> &str {
    checkbox_prefix(label)
        .and_then(|prefix| label.strip_prefix(prefix))
        .unwrap_or(label)
}

fn choice_matches(expected: &str, visible: &str) -> bool {
    let visible = strip_checkbox(visible);
    if expected == visible {
        return true;
    }
    // Wrapped rows can split either on whitespace or mid-word at column 80.
    let squash = |text: &str| text.split_whitespace().collect::<String>();
    squash(expected) == squash(visible)
}

fn agy_prompt(screen: &str, log: &Path) -> Option<Prompt> {
    let visible = visible_tail(screen)?;
    let questions = agy_open_questions(log)?;
    let mut matches = questions
        .into_iter()
        .filter_map(|question| agy_match(question, &visible));
    let found = matches.next()?;
    matches.next().is_none().then_some(found)
}

fn agy_match(question: AgyQuestion, visible: &VisibleTail<'_>) -> Option<Prompt> {
    let tail = &visible.choices;
    let (cursor, multi_select) = (visible.cursor, visible.multi_select);
    if question.question.trim().is_empty() || question.options.is_empty() {
        return None;
    }
    let mut expected = question.options.clone();
    expected.push("Write-in...".into());
    if tail.last()?.number != expected.len()
        || !tail.iter().all(|item| {
            expected
                .get(item.number - 1)
                .is_some_and(|choice| choice_matches(choice, &item.full))
        })
    {
        return None;
    }
    let multi = multi_select || question.is_multi_select;
    let mut choices: Vec<String> = expected
        .into_iter()
        .enumerate()
        .map(|(idx, option)| {
            let prefix = tail
                .iter()
                .find(|item| item.number == idx + 1)
                .and_then(|item| checkbox_prefix(item.label));
            if multi && option != "Write-in..." {
                format!("{}{option}", prefix.unwrap_or("[ ] "))
            } else {
                option
            }
        })
        .collect();
    if multi {
        choices.push("Submit".into());
    }
    let id = prompt_id(&question.question, &choices);
    Some(Prompt {
        question: question.question,
        choices,
        details: Vec::new(),
        numbered: !multi,
        cursor,
        id,
        cut: false,
        reply: None,
        input: false,
        screen: false,
        multi_select: multi,
        questions: Vec::new(),
    })
}

fn agy_open_questions(path: &Path) -> Option<Vec<AgyQuestion>> {
    let tail = log_tail(path)?;
    let mut answered = std::collections::HashSet::new();
    for line in tail.rsplit(|&byte| byte == b'\n') {
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(line) else {
            continue;
        };
        let Some(step) = record["step_index"].as_i64() else {
            continue;
        };
        if record["type"] != "PLANNER_RESPONSE" {
            if matches!(
                record["status"].as_str(),
                Some("DONE" | "ERROR" | "INVALID")
            ) {
                answered.insert(step);
            }
            continue;
        }
        let Some(calls) = record["tool_calls"].as_array() else {
            continue;
        };
        for (index, call) in calls.iter().enumerate().rev() {
            if call["name"] != "ask_question" {
                continue;
            }
            let Some(call_step) = i64::try_from(index + 1)
                .ok()
                .and_then(|offset| step.checked_add(offset))
            else {
                continue;
            };
            if !answered.contains(&call_step) {
                return serde_json::from_value(call["args"]["questions"].clone()).ok();
            }
        }
    }
    None
}

/// The last whole records of a log, up to `LOG_TAIL_BYTES`.
pub(crate) fn log_tail(path: &Path) -> Option<Vec<u8>> {
    if !std::fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut file = std::fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() {
        return None;
    }
    let start = metadata.len().saturating_sub(LOG_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut tail = Vec::new();
    file.take(LOG_TAIL_BYTES).read_to_end(&mut tail).ok()?;
    // The cap can land in the middle of a record, which must not count as a complete record.
    Some(if start > 0 {
        tail[tail.iter().position(|&byte| byte == b'\n')? + 1..].to_vec()
    } else {
        tail
    })
}
