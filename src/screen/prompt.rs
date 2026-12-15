//! Parse pane questions and map their choices to keys.

use super::pi_prompt::PI_PLAN_TITLE;

/// A question on an agent's screen and the choices it offers, in screen order.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Prompt {
    /// The rows above the choices, up to a rule, an earlier history row, or a header row.
    pub question: String,
    pub choices: Vec<String>,
    /// Log-backed descriptions in choice order, with empty entries for choices without one.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub details: Vec<String>,
    /// Numbered choices take their number as the key; unnumbered ones take arrow keys.
    pub numbered: bool,
    /// The choice the screen's cursor marker is on.
    pub cursor: usize,
    /// A hash of the question and choices, so an answer can prove it saw this prompt.
    pub id: String,
    /// No rule, history, or header row closes the question above, so rows of it can be off the
    /// screen.
    #[serde(skip)]
    pub cut: bool,
    /// The Codex `questionItemId` of an async question read from the log. The answer goes as
    /// a typed reply that names it, not as keys (codex-rs/tui/src/async_question_reply.rs).
    #[serde(skip)]
    pub reply: Option<String>,
    /// The question takes typed text, not a choice: Pi's `ctx.ui.input` dialog.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub input: bool,
    /// A screen card: `question` holds the pane's rows, and each choice presses one key
    /// (src/screen/screen_prompt.rs).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub screen: bool,
    /// A multi-select choice list (`space Toggle · enter Submit`): checkbox choices toggle with
    /// Space, and the final synthetic `"Submit"` choice presses Enter.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multi_select: bool,
    /// Structured multi-question batch from Swarm's unified `ask_user_question` tool,
    /// answered in one submit with instant local tab stepping and always-available typing.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub questions: Vec<crate::question::QuestionItem>,
}

/// Rows that end a choice list on every prompt seen: Claude permission and AskUserQuestion,
/// Codex approval and folder trust, AGY folder trust and ask_question, pi folder trust
/// (tests/fixtures/screens).
pub(super) const PROMPT_FOOTERS: &[&str] = &[
    "esc to cancel",
    "press enter to confirm",
    "enter continue",
    "enter to select",
    "enter select",
    "enter submit",
    "enter confirm",
    "tab amend",
];
/// Choice cursors: Claude and Codex `❯` and `›`, AGY `>`, and pi `→` (pi-trust.txt).
pub(super) const CURSORS: &[char] = &['❯', '›', '>', '→'];
/// Rows the question does not reach past: a history entry's marker.
const HISTORY: &[char] = &['❯', '›', '>', '•', '⏺', '●', '↳', '✻', '▸'];
/// Rows that open a whole-screen question, so nothing of it is above them: AGY's folder trust
/// screen (agy-trust.txt), which a pane shows first with no rule or history row above.
const HEADERS: &[&str] = &["Accessing workspace:"];
const HOOK_TITLE: &str = "Hooks need review";
const HOOK_CHOICES: [&str; 3] = [
    "Review hooks",
    "Trust all and continue",
    "Continue without trusting (hooks won't run)",
];
const HOOK_FOOTER: &str = "enter confirm · esc skip";
const TRUST_FOOTER: &str = "enter continue · esc back";
const TRUST_LAST_CHOICE: &str = "Back to Agent Command Center";

/// A numbered choice's number, label, and label column, as in `❯ 1. Yes` or `  2. No`.
pub(super) fn numbered_choice(line: &str) -> Option<(usize, &str, usize)> {
    let rest = line.trim_start().trim_start_matches(CURSORS).trim_start();
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    let after = rest[digits..].strip_prefix(". ")?.trim_start();
    let label = after.trim_end();
    let column = line.chars().count() - after.chars().count();
    (!label.is_empty()).then_some((rest[..digits].parse().ok()?, label, column))
}

fn indent(line: &str) -> usize {
    line.chars().count() - line.trim_start().chars().count()
}

/// How many status rows a live prompt's footer can have below it, such as AGY's mode line.
pub(super) const ROWS_BELOW_FOOTER: usize = 2;

// A composer below the list makes it history. Blank rows do not count as status rows.
fn live_footer_rows(lines: &[&str]) -> impl Iterator<Item = usize> {
    (0..lines.len())
        .rev()
        .filter(move |&index| !lines[index].trim().is_empty())
        .take(ROWS_BELOW_FOOTER + 1)
        .take_while(move |&index| !lines[index].trim_start().starts_with(CURSORS))
}

fn last_numbered_choice(lines: &[&str]) -> Option<usize> {
    let last = lines.iter().rposition(|line| !line.trim().is_empty())?;
    // The last choice can wrap onto rows below it.
    (last.saturating_sub(3)..=last)
        .rev()
        .find(|&row| numbered_choice(lines[row]).is_some())
}

fn ends_in_choice(lines: &[&str], number: usize, expected: &str) -> bool {
    let Some(row) = last_numbered_choice(lines) else {
        return false;
    };
    let Some((found, label, _)) = numbered_choice(lines[row]) else {
        return false;
    };
    let mut rest = expected.strip_prefix(label);
    for part in lines[row + 1..].iter().map(|line| line.trim()) {
        if !part.starts_with('─') {
            rest = rest.and_then(|text| text.trim_start().strip_prefix(part));
        }
    }
    found == number && rest == Some("")
}

fn codex_choice_open(rows: &str, footer: &str, number: usize, label: &str) -> bool {
    let lines: Vec<&str> = rows.trim_end().lines().collect();
    live_footer_rows(&lines).any(|index| {
        lines[index].trim() == footer && ends_in_choice(&lines[..index], number, label)
    })
}

pub fn codex_hook_review_open(rows: &str) -> bool {
    codex_choice_open(rows, HOOK_FOOTER, 3, HOOK_CHOICES[2])
}

/// Block sends even when a short pane shows only the last choice and footer.
/// This is not enough evidence to show an answer card or issue choice keys.
pub fn codex_question_open(rows: &str) -> bool {
    prompt(rows).is_some()
        || codex_hook_review_open(rows)
        || codex_choice_open(rows, TRUST_FOOTER, 2, TRUST_LAST_CHOICE)
        || codex_choice_open(rows, "enter continue · esc quit", 2, "Quit")
}

/// The prompt a pane's screen shows: at least two choices with only blank rows between the last
/// one and a known footer row near the bottom, or, on the submit tab of a Claude question with
/// several tabs, at the bottom with no footer row. Numbered choices run 1, 2, … and may have a
/// description or a rule row between them; unnumbered ones (AGY folder trust) are a cursor row and
/// the rows below it at the same label column.
pub fn prompt(rows: &str) -> Option<Prompt> {
    let lines: Vec<&str> = rows.trim_end().lines().collect();
    let is_footer = |line: &str| {
        let line = line.to_lowercase();
        PROMPT_FOOTERS.iter().any(|footer| line.contains(footer))
    };
    // AGY's status row also says "esc to cancel", so each footer candidate near the bottom is tried.
    for index in live_footer_rows(&lines) {
        if is_footer(lines[index])
            && let Some(found) = prompt_above(&lines, index)
        {
            return Some(found);
        }
    }
    // The submit tab of a Claude question with several tabs has no footer row, and its cursor row
    // is the bottom choice. Its tab bar row, as `←  ☒ Color  ☒ Size  ✔ Submit  →`, marks the
    // question; the other tabs have a footer row and are read above.
    let is_tab_bar = |line: &&str| {
        let line = line.trim();
        line.starts_with('←') && line.ends_with('→')
    };
    if lines.iter().any(is_tab_bar) {
        return prompt_above(&lines, lines.len());
    }
    None
}

/// The prompt a screen shows, read again from the pane's history when nothing closes its question
/// above. None when that read fails or nothing closes the question there either: a pane can keep
/// no row above its screen, so no read proves the question starts at its top row. Such a prompt,
/// as Codex's folder trust screen, gets a screen card (ADR 0159).
pub fn whole_prompt(screen: &str, history: impl FnOnce() -> Option<String>) -> Option<Prompt> {
    let found = prompt(screen)?;
    if !found.cut {
        return Some(found);
    }
    let whole = prompt(&history()?)?;
    (!whole.cut).then_some(whole)
}

fn prompt_above(lines: &[&str], footer: usize) -> Option<Prompt> {
    let last_choice = last_numbered_choice(&lines[..footer]);

    let (first, choices, numbered, cursor) = if let Some(mut index) = last_choice {
        let mut number = numbered_choice(lines[index])?.0;
        let mut rows = vec![index];
        while number > 1 {
            let found = (index.saturating_sub(6)..index)
                .rev()
                .find(|&row| numbered_choice(lines[row]).is_some_and(|(n, ..)| n == number - 1))?;
            rows.push(found);
            index = found;
            number -= 1;
        }
        rows.reverse();

        // A label takes every row up to the next choice, so a wrapped path or a description
        // is shown and hashed with it. A row left of the label column is not the label's, so
        // the list is not a prompt — except in AGY's `↑/↓ Navigate` prompts, whose Bubbletea
        // list wraps long choices at col 0 or the number column without hanging indent.
        let ends = rows[1..].iter().copied().chain([footer]);
        let nav_footer = lines
            .get(footer)
            .is_some_and(|line| line.to_lowercase().contains("↑/↓ navigate"));
        let has_cursor = rows
            .iter()
            .any(|&row| lines[row].trim_start().starts_with(CURSORS));
        let allow_unindented_wrap = nav_footer && has_cursor;

        let labels: Vec<String> = rows
            .iter()
            .zip(ends)
            .map(|(&row, end)| {
                let (_, label, column) = numbered_choice(lines[row])?;
                let mut joined = label.to_string();
                for line in &lines[row + 1..end] {
                    let text = line.trim();
                    if text.is_empty() || text.starts_with('─') {
                        continue;
                    }

                    if indent(line) < column {
                        if !allow_unindented_wrap || text.starts_with(CURSORS) {
                            return None;
                        }
                        if !joined.ends_with('-') {
                            joined.push(' ');
                        }
                        joined.push_str(text);
                    } else {
                        joined.push('\n');
                        joined.push_str(text);
                    }
                }

                Some(joined)
            })
            .collect::<Option<_>>()?;

        let cursor = rows
            .iter()
            .position(|&row| lines[row].trim_start().starts_with(CURSORS))
            .unwrap_or(0);
        (rows[0], labels, true, cursor)
    } else {
        // The column a row's label starts in, past a cursor marker and its space.
        let label_column = |line: &str| {
            let text = line.trim_start();
            let indent = line.chars().count() - text.chars().count();

            match text.strip_prefix(CURSORS) {
                Some(rest) => {
                    indent + 1 + (text.chars().count() - 1 - rest.trim_start().chars().count())
                }
                None => indent,
            }
        };

        let last = lines[..footer]
            .iter()
            .rposition(|line| !line.trim().is_empty())?;
        let column = label_column(lines[last]);
        let mut first = last;
        while first > 0
            && !lines[first - 1].trim().is_empty()
            && label_column(lines[first - 1]) == column
        {
            first -= 1;
        }

        let rows = first..=last;
        let cursors: Vec<usize> = rows
            .clone()
            .filter(|&row| lines[row].trim_start().starts_with(CURSORS))
            .map(|row| row - first)
            .collect();
        let [cursor] = cursors[..] else {
            return None;
        };

        let labels: Vec<String> = rows
            .map(|row| {
                lines[row]
                    .trim()
                    .trim_start_matches(CURSORS)
                    .trim()
                    .to_string()
            })
            .collect();
        (first, labels, false, cursor)
    };
    if choices.len() < 2 || choices.iter().any(String::is_empty) {
        return None;
    }

    // The whole question up to a rule or a history row, so no row of a long command is left
    // out of the card or the id. Both start at column 0 on every capture; the question's own
    // rows are indented, so a command row such as `> /tmp/out` stays in the question.
    let mut question = Vec::new();
    let mut bounded = false;
    for line in lines[..first].iter().rev() {
        let text = line.trim();
        if text.is_empty() {
            continue;
        }
        if line.starts_with('─') || line.starts_with(HISTORY) {
            bounded = true;
            break;
        }

        question.push(text);
        if HEADERS.contains(&text) {
            bounded = true;
            break;
        }
    }
    question.reverse();

    let codex_hook_review = numbered
        && choices == HOOK_CHOICES
        && lines
            .get(footer)
            .is_some_and(|line| line.trim() == HOOK_FOOTER);

    // Only a leading title with a body bounds the card. A title inside a heredoc
    // must not truncate the question or change the boundary used for an answer.
    if codex_hook_review && matches!(question.as_slice(), [HOOK_TITLE, _, ..]) {
        bounded = true;
    }
    let question = question.join("\n");

    let multi_select = lines.get(footer).is_some_and(|line| {
        let lower = line.to_lowercase();
        lower.contains("space toggle") && lower.contains("enter submit")
    });
    let mut choices = choices;
    if multi_select {
        choices.push("Submit".into());
    }
    let id = prompt_id(&question, &choices);

    Some(Prompt {
        question,
        choices,
        details: Vec::new(),
        numbered: numbered && !multi_select,
        cursor,
        id,
        cut: !bounded,
        reply: None,
        input: false,
        screen: false,
        multi_select,
        ..Default::default()
    })
}

pub(super) fn prompt_id(question: &str, choices: &[String]) -> String {
    // FNV-1a: stable across builds, so a listing and a later answer agree.
    let id = std::iter::once(question)
        .chain(choices.iter().map(String::as_str))
        .flat_map(|part| part.bytes().chain([0]))
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    format!("{id:016x}")
}

impl Prompt {
    /// This heading is supplied by Swarm's Pi plan tool, not by the HUD.
    pub fn is_pi_plan(&self) -> bool {
        self.question.starts_with(&format!("{PI_PLAN_TITLE}\n\n"))
            && (self.choices.is_empty() || self.choices == ["Request changes", "Approve"])
    }

    /// The tmux keys that pick choice `index`: its number, or arrows from the cursor then Enter.
    pub fn keys(&self, index: usize) -> Option<Vec<String>> {
        if index >= self.choices.len() {
            return None;
        }
        if self.screen {
            return super::screen_prompt::SCREEN_KEYS
                .get(index)
                .map(|key| vec![key.to_string()]);
        }
        if self.multi_select {
            if index + 1 == self.choices.len() {
                return Some(vec!["Enter".to_string()]);
            }
            let arrow = if index > self.cursor { "Down" } else { "Up" };
            let mut keys = vec![arrow.to_string(); index.abs_diff(self.cursor)];
            let label = self.choices[index].trim_start();
            let toggle = label.starts_with("[ ]")
                || label.starts_with("[x]")
                || label.starts_with("[X]")
                || label.starts_with("[✓]");
            keys.push(if toggle { "Space" } else { "Enter" }.to_string());
            return Some(keys);
        }
        if self.numbered {
            return Some(vec![(index + 1).to_string()]);
        }
        let arrow = if index > self.cursor { "Down" } else { "Up" };
        let mut keys = vec![arrow.to_string(); index.abs_diff(self.cursor)];
        keys.push("Enter".to_string());
        Some(keys)
    }
}
