//! Swarm's unified question tool (`ask_user_question`): shared schema, validation,
//! formatting, and file-based handoff between agent MCP/extension tools and the Swarm app.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

mod files;
pub use files::*;

/// Prefix for `Prompt::id` values backed by a Swarm question request.
pub const PROMPT_ID_PREFIX: &str = "q:";
/// Maximum number of questions in one batch.
pub const MAX_QUESTIONS: usize = 12;
/// Maximum number of choices on one question.
pub const MAX_OPTIONS: usize = 20;
/// Tool name exposed by `swarm mcp` and Pi's Swarm extension.
pub const TOOL_NAME: &str = "ask_user_question";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QuestionAnswer {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selected: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionBatchAnswer {
    pub answers: Vec<QuestionAnswer>,
}

/// MCP `tools/list` entry for `ask_user_question`.
/// Uses basic JSON Schema (no `oneOf`/`anyOf`) so Gemini, Claude, and Codex all accept it.
pub fn mcp_tool_definition() -> Value {
    json!({
        "name": TOOL_NAME,
        "description": "Ask the owner one or more questions in the Swarm app and wait for their answers. Supports single-choice, multi-select (MCQ), and open free-text questions, and every question always includes a free-text typing option in the UI (so do not add an 'Other' option). Use this whenever your turn stops to wait for the owner's answer, decision, or confirmation. Show long content (diffs, lists, plans) in your message before calling this tool.",
        "inputSchema": {
            "type": "object",
            "properties": {
                "questions": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_QUESTIONS,
                    "description": "One or more questions shown together in one interactive Swarm card.",
                    "items": {
                        "type": "object",
                        "properties": {
                            "question": {
                                "type": "string",
                                "minLength": 1,
                                "description": "The question to ask the owner."
                            },
                            "header": {
                                "type": "string",
                                "description": "Optional short tab label (1-3 words), e.g. 'Scope' or 'Format'."
                            },
                            "options": {
                                "type": "array",
                                "description": "Optional choices. Omit or leave empty for a free-text-only question. Put a recommended choice first prefixed with '(Recommended)'. Do not add an 'Other' option; the UI always shows a typing box.",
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
    matches!(
        name,
        "ask_user_question"
            | "mcp__swarm__ask_user_question"
            | "mcp_swarm_ask_user_question"
            | "swarm__ask_user_question"
            | "swarm:ask_user_question"
            | "swarm_ask_user_question"
    )
}

fn clean_multiline(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .chars()
        .filter(|&c| c == '\n' || !c.is_control())
        .collect::<String>()
        .trim()
        .to_owned()
}

fn clean_inline(text: &str) -> String {
    text.chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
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
    for (idx, item) in raw_items.into_iter().enumerate() {
        let Some(obj) = item.as_object() else {
            return Err(format!("question {} must be an object", idx + 1));
        };
        let question = obj
            .get("question")
            .or_else(|| obj.get("title"))
            .and_then(Value::as_str)
            .map(clean_multiline)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                format!(
                    "question {} must have a non-empty `question` string",
                    idx + 1
                )
            })?;

        let header = obj
            .get("header")
            .and_then(Value::as_str)
            .map(clean_inline)
            .unwrap_or_default();

        let multi_select = obj
            .get("multi_select")
            .or_else(|| obj.get("multiSelect"))
            .or_else(|| obj.get("is_multi_select"))
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let raw_options = obj
            .get("options")
            .or_else(|| obj.get("choices"))
            .and_then(Value::as_array);

        let mut options = Vec::new();
        let mut seen = HashSet::new();
        if let Some(list) = raw_options {
            if list.len() > MAX_OPTIONS {
                return Err(format!(
                    "question {} has too many options (max {MAX_OPTIONS})",
                    idx + 1
                ));
            }
            for opt in list {
                let (label, description) = if let Some(s) = opt.as_str() {
                    (clean_inline(s), String::new())
                } else if let Some(opt_obj) = opt.as_object() {
                    let label = opt_obj
                        .get("label")
                        .or_else(|| opt_obj.get("title"))
                        .and_then(Value::as_str)
                        .map(clean_inline)
                        .unwrap_or_default();
                    let description = opt_obj
                        .get("description")
                        .and_then(Value::as_str)
                        .map(clean_multiline)
                        .unwrap_or_default();
                    (label, description)
                } else {
                    return Err(format!(
                        "question {} has an invalid option (expected string or object)",
                        idx + 1
                    ));
                };
                if label.is_empty() {
                    return Err(format!("question {} has an empty option label", idx + 1));
                }
                if !seen.insert(label.clone()) {
                    return Err(format!(
                        "question {} has duplicate option label {label:?}",
                        idx + 1
                    ));
                }
                options.push(QuestionOption { label, description });
            }
        }

        let multi_select = multi_select && !options.is_empty();
        out.push(QuestionItem {
            question,
            header,
            options,
            multi_select,
        });
    }
    Ok(out)
}

/// Validate a batch of owner answers against the asked questions.
pub fn validate_batch_answer(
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
    for (idx, (item, answer)) in questions.iter().zip(&batch.answers).enumerate() {
        let text = answer.text.trim();
        if answer.selected.is_empty() && text.is_empty() {
            return Err(format!("swarm: question {} has no answer", idx + 1));
        }
        if !item.multi_select && answer.selected.len() > 1 {
            return Err(format!(
                "swarm: question {} allows only one selected option",
                idx + 1
            ));
        }
        let mut seen = HashSet::new();
        for picked in &answer.selected {
            if !item.options.iter().any(|opt| opt.label == *picked) {
                return Err(format!(
                    "swarm: question {} has no option {picked:?}",
                    idx + 1
                ));
            }
            if !seen.insert(picked.as_str()) {
                return Err(format!(
                    "swarm: question {} selected {picked:?} more than once",
                    idx + 1
                ));
            }
        }
    }
    Ok(())
}

/// Format one `QuestionAnswer` as a concise display string.
pub fn format_single_answer(answer: &QuestionAnswer) -> String {
    let text = answer.text.trim();
    match (answer.selected.is_empty(), text.is_empty()) {
        (false, true) => answer.selected.join(", "),
        (true, false) => text.to_owned(),
        (false, false) => format!("{} — {text}", answer.selected.join(", ")),
        (true, true) => String::new(),
    }
}

/// Format batch answers as structured JSON for both the LLM tool result and transcript normalizers.
pub fn format_answers_json(questions: &[QuestionItem], batch: &QuestionBatchAnswer) -> String {
    let entries: Vec<Value> = questions
        .iter()
        .zip(&batch.answers)
        .map(|(q, a)| {
            let mut obj = json!({
                "question": q.question,
                "answer": format_single_answer(a),
            });
            if !a.selected.is_empty() {
                obj["selected"] = json!(a.selected);
            }
            let text = a.text.trim();
            if !text.is_empty() {
                obj["text"] = json!(text);
            }
            obj
        })
        .collect();
    json!({ "answers": entries }).to_string()
}

/// Parse `format_answers_json` output back into `(question, answer)` pairs for transcript views.
pub fn parse_answers_json(raw: &str) -> Option<Vec<(String, String)>> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let parsed: Value = serde_json::from_str(trimmed).ok()?;
    let list = parsed.get("answers")?.as_array()?;
    let mut out = Vec::with_capacity(list.len());
    for entry in list {
        let question = entry.get("question")?.as_str()?.to_owned();
        let answer = entry.get("answer")?.as_str()?.to_owned();
        out.push((question, answer));
    }
    Some(out)
}

/// Build the `Prompt` wire payload shown by the Swarm web UI, sidebar, and macOS HUD.
pub fn to_prompt(request: &QuestionRequest) -> crate::screen::Prompt {
    let first = request.questions.first();
    let count = request.questions.len();
    let question = match first {
        Some(q) if count > 1 => format!("Question 1/{count}: {}", q.question),
        Some(q) => q.question.clone(),
        None => String::new(),
    };
    // Expose flat choices for single-question single-select so the macOS HUD can answer with one
    // click; multi-question and multi-select leave flat choices empty so HUD opens the chat card.
    let simple_choice =
        count == 1 && first.is_some_and(|q| !q.multi_select && !q.options.is_empty());
    let (choices, details) = if simple_choice {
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
        numbered: simple_choice,
        cursor: 0,
        id: format!("{PROMPT_ID_PREFIX}{}", request.id),
        cut: false,
        reply: None,
        input: true,
        screen: false,
        multi_select: first.is_some_and(|q| q.multi_select),
        questions: request.questions.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_multi_question_mcq_single_and_free_text() {
        let args = json!({
            "questions": [
                {
                    "question": "Pick scope",
                    "header": "Scope",
                    "options": [
                        {"label": "(Recommended) All CLIs", "description": "AGY, Claude, Codex, Pi"},
                        {"label": "AGY only"}
                    ]
                },
                {
                    "question": "Pick features",
                    "multi_select": true,
                    "options": ["Tabs", "Keyboard"]
                },
                {
                    "question": "Any custom note?"
                }
            ]
        });
        let parsed = parse_questions_args(&args).unwrap();
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].header, "Scope");
        assert!(!parsed[0].multi_select);
        assert_eq!(parsed[0].options[0].description, "AGY, Claude, Codex, Pi");
        assert!(parsed[1].multi_select);
        assert_eq!(parsed[1].options.len(), 2);
        assert!(parsed[2].options.is_empty());
        assert!(!parsed[2].multi_select);
    }

    #[test]
    fn parses_single_question_shorthand_and_rejects_bad_input() {
        let shorthand = json!({
            "question": "Continue?",
            "choices": ["Yes", "No"]
        });
        let parsed = parse_questions_args(&shorthand).unwrap();
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].options.len(), 2);

        assert!(parse_questions_args(&json!({"questions": []})).is_err());
        assert!(
            parse_questions_args(&json!({"questions": [{"question": "Q", "options": ["A", "A"]}]}))
                .is_err()
        );
    }

    #[test]
    fn validates_and_roundtrips_batch_answers() {
        let questions = parse_questions_args(&json!({
            "questions": [
                {"question": "Pick one", "options": ["A", "B"]},
                {"question": "Pick many", "multi_select": true, "options": ["X", "Y"]},
                {"question": "Name?"}
            ]
        }))
        .unwrap();
        let batch = QuestionBatchAnswer {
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
                    text: "Swarm".into(),
                },
            ],
        };
        validate_batch_answer(&questions, &batch).unwrap();
        let encoded = format_answers_json(&questions, &batch);
        let decoded = parse_answers_json(&encoded).unwrap();
        assert_eq!(
            decoded,
            vec![
                ("Pick one".into(), "A".into()),
                ("Pick many".into(), "X, Y — plus Z".into()),
                ("Name?".into(), "Swarm".into()),
            ]
        );

        // Rejects unanswered question and unknown option.
        let empty = QuestionBatchAnswer {
            answers: vec![
                QuestionAnswer::default(),
                batch.answers[1].clone(),
                batch.answers[2].clone(),
            ],
        };
        assert!(validate_batch_answer(&questions, &empty).is_err());
        let bad_option = QuestionBatchAnswer {
            answers: vec![
                QuestionAnswer {
                    selected: vec!["Nope".into()],
                    text: String::new(),
                },
                batch.answers[1].clone(),
                batch.answers[2].clone(),
            ],
        };
        assert!(validate_batch_answer(&questions, &bad_option).is_err());
    }
}
