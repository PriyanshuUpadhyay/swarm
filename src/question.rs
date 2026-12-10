//! Shared types, schema, validation, and file-based handoff for Swarm's unified question tool
//! (`ask_user_question`), exposed to AGY, Claude, Codex, and Pi inside Swarm sessions.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

mod files;

pub use files::{
    QuestionPoll, QuestionRequest, active_by_agent, add_request, answer_request,
    answer_single_choice, answer_single_text, cancel_for_agent, poll_request, remove_request,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

/// Prefix for Swarm-owned question prompt IDs in `swarm agents --json` and `swarm answer`.
pub const PROMPT_ID_PREFIX: &str = "q:";
/// Maximum number of questions in one `ask_user_question` call.
pub const MAX_QUESTIONS: usize = 12;
/// Maximum number of options per question.
const MAX_OPTIONS: usize = 20;
/// Canonical MCP server name registered for Swarm's question tool.
pub const MCP_SERVER_NAME: &str = "swarm";
/// Canonical MCP / extension tool name.
pub const TOOL_NAME: &str = "ask_user_question";
/// Claude Code qualified MCP tool name for `--allowedTools`.
pub const CLAUDE_MCP_TOOL_NAME: &str = "mcp__swarm__ask_user_question";
/// Environment variables forwarded from each CLI to the `swarm mcp` child process.
pub const MCP_ENV_VARS: [&str; 3] = ["SWARM_HOME", "SWARM_SESSION_ID", "SWARM_AGENT_ID"];

/// One selectable option in a question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

/// One question in an `ask_user_question` call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionItem {
    pub question: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub header: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<QuestionOption>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub multi_select: bool,
}

/// Owner's answer to a single question (selected option labels and/or typed text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAnswer {
    #[serde(default)]
    pub selected: Vec<String>,
    #[serde(default)]
    pub text: String,
}

/// Full batch of answers for all questions in one prompt card.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionBatchAnswer {
    pub answers: Vec<QuestionAnswer>,
}

/// MCP `tools/list` definition for `ask_user_question`.
/// Uses only basic JSON Schema constructs (no `oneOf`/`anyOf`) so Gemini, Claude, and Codex all
/// accept it cleanly.
pub fn mcp_tool_definition() -> Value {
    json!({
        "name": TOOL_NAME,
        "description": "Ask the owner one or more questions in Swarm's UI and wait for their answers. Supports single-choice, multi-select (MCQ), and free-text questions. Every question always includes a free-text typing option in Swarm's UI, so do not add an 'Other' option.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_QUESTIONS,
                    "description": "Ordered list of questions to present as stepped tabs in one card.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "question": {
                                "type": "string",
                                "minLength": 1,
                                "description": "The full question text shown to the owner."
                            },
                            "header": {
                                "type": "string",
                                "description": "Optional short tab label (1-3 words, e.g. 'Scope', 'Auth')."
                            },
                            "options": {
                                "type": "array",
                                "maxItems": MAX_OPTIONS,
                                "description": "Optional choices. Omit or leave empty for a free-text-only question. Swarm always provides a typing box.",
                                "items": {
                                    "type": "object",
                                    "properties": {
                                        "label": {
                                            "type": "string",
                                            "minLength": 1,
                                            "description": "Short choice label."
                                        },
                                        "description": {
                                            "type": "string",
                                            "description": "Optional explanation shown under the choice label."
                                        }
                                    },
                                    "required": ["label"]
                                }
                            },
                            "multi_select": {
                                "type": "boolean",
                                "default": false,
                                "description": "Set true to allow selecting multiple options (MCQ checkboxes). Default false."
                            }
                        },
                        "required": ["question"]
                    }
                }
            },
            "required": ["questions"]
        },
        "annotations": {
            "readOnlyHint": true,
            "destructiveHint": false,
            "idempotentHint": false,
            "openWorldHint": false
        }
    })
}

/// Whether `name` identifies Swarm's question tool across AGY, Claude, Codex, and Pi.
pub fn is_swarm_question_tool(name: &str) -> bool {
    if name == TOOL_NAME || name == CLAUDE_MCP_TOOL_NAME {
        return true;
    }

    let Some(rest) = name.strip_suffix(TOOL_NAME) else {
        return false;
    };

    matches!(rest, "mcp_swarm_" | "swarm__" | "swarm:" | "swarm_")
}

fn clean_multiline(text: &str) -> String {
    let lf = text.replace("\r\n", "\n").replace('\r', "\n");
    crate::view::claude_text::cleaned(&lf).trim().to_owned()
}

fn clean_inline(text: &str) -> String {
    let cleaned = crate::view::claude_text::cleaned(text);
    crate::view::tree::one_line(&cleaned)
}

/// Parse tool arguments for `ask_user_question`.
/// Accepts `{ "questions": [...] }` as well as single-question shorthand `{ "question": "...", ... }`,
/// option objects `{ label, description? }` or plain strings, and `multi_select` / `multiSelect` / `is_multi_select`.
pub fn parse_questions_args(args: &Value) -> Result<Vec<QuestionItem>, String> {
    let raw_items: Vec<&Value> = if let Some(list) = args.get("questions").and_then(Value::as_array)
    {
        list.iter().collect()
    } else if args.get("question").and_then(Value::as_str).is_some() {
        vec![args]
    } else {
        return Err("questions must be a non-empty array of question objects".into());
    };

    if raw_items.is_empty() {
        return Err("questions must contain at least one question".into());
    }
    if raw_items.len() > MAX_QUESTIONS {
        return Err(format!(
            "at most {MAX_QUESTIONS} questions are allowed per call"
        ));
    }

    let mut out = Vec::with_capacity(raw_items.len());
    for (idx, item) in raw_items.iter().enumerate() {
        out.push(parse_one_question(item, idx)?);
    }

    Ok(out)
}

fn parse_one_question(item: &Value, idx: usize) -> Result<QuestionItem, String> {
    let question = item
        .get("question")
        .and_then(Value::as_str)
        .map(clean_multiline)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("question {} must have a non-empty question string", idx + 1))?;

    let header = item
        .get("header")
        .and_then(Value::as_str)
        .map(clean_inline)
        .unwrap_or_default();

    let multi_select = item
        .get("multi_select")
        .or_else(|| item.get("multiSelect"))
        .or_else(|| item.get("is_multi_select"))
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let options = parse_question_options(item, idx)?;
    let multi_select = multi_select && !options.is_empty();

    Ok(QuestionItem {
        question,
        header,
        options,
        multi_select,
    })
}

fn parse_question_options(item: &Value, idx: usize) -> Result<Vec<QuestionOption>, String> {
    let Some(raw_opts) = item
        .get("options")
        .or_else(|| item.get("choices"))
        .and_then(Value::as_array)
    else {
        return Ok(Vec::new());
    };

    if raw_opts.len() > MAX_OPTIONS {
        return Err(format!(
            "question {} has too many options (max {MAX_OPTIONS})",
            idx + 1
        ));
    }

    let mut options = Vec::with_capacity(raw_opts.len());
    for (opt_idx, opt) in raw_opts.iter().enumerate() {
        let (label, description) = if let Some(text) = opt.as_str() {
            (clean_inline(text), String::new())
        } else if let Some(obj) = opt.as_object() {
            let label = obj
                .get("label")
                .and_then(Value::as_str)
                .map(clean_inline)
                .unwrap_or_default();
            let description = obj
                .get("description")
                .and_then(Value::as_str)
                .map(clean_multiline)
                .unwrap_or_default();
            (label, description)
        } else {
            return Err(format!(
                "question {} option {} must be a string or object with label",
                idx + 1,
                opt_idx + 1
            ));
        };

        if label.is_empty() {
            return Err(format!(
                "question {} option {} must have a non-empty label",
                idx + 1,
                opt_idx + 1
            ));
        }
        if options
            .iter()
            .any(|existing: &QuestionOption| existing.label == label)
        {
            return Err(format!(
                "question {} has duplicate option label {label:?}",
                idx + 1
            ));
        }

        options.push(QuestionOption { label, description });
    }

    Ok(options)
}

/// Validate a batch of owner answers against the asked questions.
fn validate_batch_answer(
    questions: &[QuestionItem],
    batch: &QuestionBatchAnswer,
) -> Result<(), String> {
    if batch.answers.len() != questions.len() {
        return Err(format!(
            "swarm: expected {} answers, got {}",
            questions.len(),
            batch.answers.len()
        ));
    }

    for (idx, (q, ans)) in questions.iter().zip(&batch.answers).enumerate() {
        let has_text = !ans.text.trim().is_empty();
        if ans.selected.is_empty() && !has_text {
            return Err(format!("swarm: question {} has no answer", idx + 1));
        }
        if !q.multi_select && ans.selected.len() > 1 {
            return Err(format!(
                "swarm: question {} allows at most one selected choice",
                idx + 1
            ));
        }

        for (i, label) in ans.selected.iter().enumerate() {
            if !q.options.iter().any(|opt| opt.label == *label) {
                return Err(format!(
                    "swarm: question {} has no option {label:?}",
                    idx + 1
                ));
            }
            if ans.selected[..i].contains(label) {
                return Err(format!(
                    "swarm: question {} repeated option {label:?}",
                    idx + 1
                ));
            }
        }
    }

    Ok(())
}

/// Format one owner answer as a concise human-readable string.
fn format_single_answer(answer: &QuestionAnswer) -> String {
    let selected = answer.selected.join(", ");
    let text = answer.text.trim();
    match (selected.is_empty(), text.is_empty()) {
        (false, true) => selected,
        (true, false) => text.to_owned(),
        (false, false) => format!("{selected} — {text}"),
        (true, true) => String::new(),
    }
}

/// Format a completed question batch as the structured JSON payload returned to MCP / Pi callers.
pub fn format_answers_json(questions: &[QuestionItem], answers: &[QuestionAnswer]) -> Value {
    let entries: Vec<Value> = questions
        .iter()
        .zip(answers)
        .map(|(q, a)| {
            let mut obj = serde_json::Map::new();
            obj.insert("question".into(), Value::String(q.question.clone()));
            obj.insert("answer".into(), Value::String(format_single_answer(a)));
            if !a.selected.is_empty() {
                obj.insert("selected".into(), json!(a.selected));
            }
            let text = a.text.trim();
            if !text.is_empty() {
                obj.insert("text".into(), Value::String(text.to_owned()));
            }
            Value::Object(obj)
        })
        .collect();

    json!({ "answers": entries })
}

/// Parse the structured JSON payload produced by `format_answers_json` back into `(question, answer)`
/// pairs for transcript normalizers.
pub fn parse_answers_json(text: &str) -> Option<Vec<(String, String)>> {
    let trimmed = text.trim();
    if !trimmed.starts_with('{') {
        return None;
    }

    let parsed: Value = serde_json::from_str(trimmed).ok()?;
    let list = parsed.get("answers")?.as_array()?;
    let mut out = Vec::with_capacity(list.len());

    for item in list {
        let q = item.get("question")?.as_str()?.trim();
        let a = item.get("answer")?.as_str()?.trim();
        if !q.is_empty() || !a.is_empty() {
            out.push((q.to_owned(), a.to_owned()));
        }
    }

    (!out.is_empty()).then_some(out)
}

/// Convert a pending `QuestionRequest` into the `Prompt` card emitted by `swarm agents --json`.
/// Single-question single-select prompts also populate flat `choices` / `details` so SwarmHUD can
/// answer them directly with one click; multi-question, multi-select, and free-text prompts leave
/// `choices` empty so HUD opens the full stepped card in the chat.
pub fn to_prompt(request: &QuestionRequest) -> crate::screen::Prompt {
    let first = request.questions.first();
    let question = match (request.questions.len(), first) {
        (n, Some(q)) if n > 1 => format!("Question 1/{n}: {}", q.question),
        (_, Some(q)) => q.question.clone(),
        (_, None) => String::new(),
    };

    let simple_single_choice = request.questions.len() == 1
        && first.is_some_and(|q| !q.multi_select && !q.options.is_empty());

    let (choices, details) = if simple_single_choice {
        let opts = &request.questions[0].options;
        (
            opts.iter().map(|o| o.label.clone()).collect(),
            opts.iter().map(|o| o.description.clone()).collect(),
        )
    } else {
        (Vec::new(), Vec::new())
    };

    crate::screen::Prompt {
        question,
        choices,
        details,
        numbered: simple_single_choice,
        id: format!("{PROMPT_ID_PREFIX}{}", request.id),
        input: true,
        multi_select: first.is_some_and(|q| q.multi_select),
        questions: request.questions.clone(),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_question_mcq_free_text_and_shorthand() {
        let args = json!({
            "questions": [
                {
                    "question": "Which scope?",
                    "header": "Scope",
                    "options": [
                        {"label": "All CLIs", "description": "AGY, Claude, Codex, Pi"},
                        "AGY only"
                    ]
                },
                {
                    "question": "Pick features",
                    "multi_select": true,
                    "options": [{"label": "Tabs"}, {"label": "Typing"}]
                },
                {
                    "question": "Any extra notes?"
                }
            ]
        });

        let items = parse_questions_args(&args).unwrap();
        assert_eq!(items.len(), 3);
        assert_eq!(items[0].header, "Scope");
        assert_eq!(items[0].options.len(), 2);
        assert_eq!(items[0].options[0].description, "AGY, Claude, Codex, Pi");
        assert_eq!(items[0].options[1].label, "AGY only");
        assert!(items[1].multi_select);
        assert!(items[2].options.is_empty());
        assert!(!items[2].multi_select);

        let short =
            parse_questions_args(&json!({"question": "Ready?", "choices": ["Yes", "No"]})).unwrap();
        assert_eq!(short.len(), 1);
        assert_eq!(short[0].options.len(), 2);
    }

    #[test]
    fn rejects_empty_duplicate_or_too_many_questions() {
        assert!(parse_questions_args(&json!({"questions": []})).is_err());
        assert!(
            parse_questions_args(&json!({
                "questions": [{"question": "Q", "options": ["A", "A"]}]
            }))
            .is_err()
        );
        let too_many: Vec<Value> = (0..=MAX_QUESTIONS)
            .map(|i| json!({"question": format!("Q{i}")}))
            .collect();
        assert!(parse_questions_args(&json!({"questions": too_many})).is_err());
    }

    #[test]
    fn validates_and_formats_batch_answers_and_roundtrips_json() {
        let items = parse_questions_args(&json!({
            "questions": [
                {"question": "Pick one", "options": ["A", "B"]},
                {"question": "Pick many", "multi_select": true, "options": ["X", "Y"]},
                {"question": "Free text"}
            ]
        }))
        .unwrap();

        let good = QuestionBatchAnswer {
            answers: vec![
                QuestionAnswer {
                    selected: vec!["A".into()],
                    text: String::new(),
                },
                QuestionAnswer {
                    selected: vec!["X".into(), "Y".into()],
                    text: "plus Z".into(),
                },
                QuestionAnswer {
                    selected: Vec::new(),
                    text: "custom".into(),
                },
            ],
        };

        assert!(validate_batch_answer(&items, &good).is_ok());

        let formatted = format_answers_json(&items, &good.answers);
        let parsed = parse_answers_json(&formatted.to_string()).unwrap();
        assert_eq!(
            parsed,
            vec![
                ("Pick one".into(), "A".into()),
                ("Pick many".into(), "X, Y — plus Z".into()),
                ("Free text".into(), "custom".into()),
            ]
        );

        let bad_single = QuestionBatchAnswer {
            answers: vec![
                QuestionAnswer {
                    selected: vec!["A".into(), "B".into()],
                    text: String::new(),
                },
                good.answers[1].clone(),
                good.answers[2].clone(),
            ],
        };
        assert!(validate_batch_answer(&items, &bad_single).is_err());
    }
}
