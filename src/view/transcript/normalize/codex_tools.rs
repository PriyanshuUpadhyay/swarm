//! Tool inputs keep scoped raw numbers; output actions defer question state to the reader.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::codex_facts::{Action, Fact};
use super::codex_questions::{self, QuestionOutput};
use super::native_json::{Fields, object};
use super::{Event, SnapshotError, ToolCallUpdate, Work};
use serde_json::{Value, json};

pub(super) fn append(
    fact: &mut Fact<'_>,
    payload: &Value,
    kind: &str,
    work: &mut dyn Work,
) -> Result<bool, SnapshotError> {
    match kind {
        "local_shell_call" => {
            let Some(action) = payload
                .object("action")
                .filter(|action| action.text("type") == "exec")
            else {
                fact.push_unknown();
                return Ok(true);
            };

            let Some(command) = action.command("command") else {
                fact.push_unknown();
                return Ok(true);
            };
            let id = payload
                .optional_text("call_id")
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| payload.text("id"));
            fact.call(
                &id,
                "exec_command",
                if payload.text("status") == "completed" {
                    "completed"
                } else {
                    "pending"
                },
                json!({"cmd":command,"cwd":action.text("working_directory")}),
            );
        }

        "web_search_call" | "tool_search_call" => {
            let web = kind == "web_search_call";
            fact.call(
                &payload.text("call_id"),
                if web { "web_search" } else { "tool_search" },
                if web { "completed" } else { "pending" },
                payload[if web { "action" } else { "arguments" }].clone(),
            );
        }
        "tool_search_output" => {
            let value = &payload["tools"];
            fact.push(Event::ToolCallUpdate(ToolCallUpdate {
                tool_call_id: payload.text("call_id"),
                status: "completed".into(),
                content: if value.is_null() {
                    String::new()
                } else {
                    tool_list(value)
                },
                ..ToolCallUpdate::default()
            }));
        }

        "function_call" | "custom_tool_call" => {
            let (Some(call_id), Some(name), Some(text)) = (
                payload.optional_text("call_id"),
                payload.optional_text("name"),
                payload.optional_text(if kind == "function_call" {
                    "arguments"
                } else {
                    "input"
                }),
            ) else {
                fact.push_unknown();
                return Ok(true);
            };

            let raw = serde_json::from_str::<Value>(&text).ok();
            if matches!(
                name.as_str(),
                "request_user_input" | "request_user_input_async"
            ) {
                let (questions, ids) = match &raw {
                    Some(raw) => codex_questions::questions(raw, work)?,
                    None => (Vec::new(), vec![String::new()]),
                };
                let event = Event::Elicitation {
                    tool_call_id: call_id.clone(),
                    questions,
                }
                .into();
                fact.actions.push(Action::Open {
                    call_id,
                    ids,
                    event,
                });
            } else {
                fact.call(
                    &call_id,
                    &name,
                    "pending",
                    raw.unwrap_or(Value::String(text)),
                );
            }
        }

        "function_call_output" | "custom_tool_call_output" => output(
            fact,
            payload,
            kind == "function_call_output",
            "call_id",
            work,
        )?,
        _ => return Ok(false),
    }

    Ok(true)
}

// A tool result uses text, so preserve its original non-exponent float spelling.
fn tool_list(value: &Value) -> String {
    use serde::Serialize;
    struct ToolList;
    impl serde_json::ser::Formatter for ToolList {
        fn write_f64<W: ?Sized + std::io::Write>(
            &mut self,
            writer: &mut W,
            value: f64,
        ) -> std::io::Result<()> {
            write!(writer, "{value}")
        }
    }
    let mut serializer = serde_json::Serializer::with_formatter(Vec::new(), ToolList);
    if value.serialize(&mut serializer).is_err() {
        return String::new();
    }
    String::from_utf8(serializer.into_inner()).unwrap_or_default()
}

pub(super) fn output(
    fact: &mut Fact<'_>,
    payload: &Value,
    is_function: bool,
    id_field: &str,
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    let (Some(call_id), Some(raw)) = (payload.optional_text(id_field), payload.get("output"))
    else {
        fact.push_unknown();
        return Ok(());
    };
    let mut tail = Vec::new();
    let (content, question) = if let Some(text) = raw.as_str() {
        let question = if is_function {
            codex_questions::output(text, work)?
        } else {
            QuestionOutput::None
        };
        (text.into(), question)
    } else if let Some(parts) = raw.as_array() {
        let mut text = String::new();
        let mut has_unknown = false;
        for raw in parts {
            work.check()?;
            if let Some(part) = object(raw) {
                let kind = part.text("type");
                if kind == "input_image" {
                    tail.push(
                        Event::Image {
                            role: "tool".into(),
                            media_type: codex_questions::media_type(part),
                            text: None,
                        }
                        .into(),
                    );
                    continue;
                }
                if matches!(kind.as_str(), "text" | "input_text")
                    && let Some(chunk) = part.optional_text("text")
                {
                    text.push_str(&chunk);
                    continue;
                }
            }
            has_unknown = true;
        }

        if has_unknown {
            tail.push(fact.unknown());
        }
        (text, QuestionOutput::None)
    } else {
        fact.push_unknown();
        return Ok(());
    };

    let event = Event::ToolCallUpdate(ToolCallUpdate {
        tool_call_id: call_id.clone(),
        status: "completed".into(),
        content,
        ..ToolCallUpdate::default()
    })
    .into();
    fact.actions.push(Action::Output {
        call_id,
        question,
        event,
        tail,
    });

    Ok(())
}
