//! Owned AGY line facts keep native event order and bounded numeric inputs.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::claude_meta::{event, ring};
use super::native_json::{Fields, object};
use super::{Event, Meta, NormalizedEvent, SnapshotError, ToolCall, ToolCallUpdate, Work};
use serde_json::Value;

#[derive(Debug, Default)]
pub(crate) struct Fact(Vec<NormalizedEvent>);

impl Fact {
    pub(crate) fn project(mut self, session_id: &str) -> Vec<NormalizedEvent> {
        super::set_session(&mut self.0, session_id);
        self.0
    }

    fn push(&mut self, event_kind: Event, meta: &Option<Meta>) {
        self.0.push(event(meta, event_kind));
    }

    fn unknown(&mut self, meta: &Option<Meta>, line: &[u8]) {
        self.0.push(super::claude_meta::unknown(line, meta));
    }

    fn ignored(&mut self, meta: &Option<Meta>, kind: &str, line: &[u8]) {
        self.0.push(super::claude_meta::ignored(kind, line, meta));
    }
}

pub(crate) fn session_id_from_path(path: &str) -> String {
    let mut parts = path.split('/');
    while let Some(part) = parts.next() {
        if part == "brain" {
            let Some(session_id) = parts.next() else {
                return String::new();
            };
            if !session_id.is_empty() && parts.next().is_some() {
                return session_id.to_owned();
            }
        }
    }
    String::new()
}

pub(crate) fn parse_fact(line: &[u8], work: &mut dyn Work) -> Result<Fact, SnapshotError> {
    work.check()?;
    let mut fact = Fact::default();
    let raw = serde_json::from_slice::<Value>(line).ok();
    let Some(record) = raw.as_ref().and_then(object) else {
        fact.unknown(&None, line);
        return Ok(fact);
    };
    let (Some(step_index), Some(timestamp)) = (
        record.token("step_index"),
        record.optional_text("created_at"),
    ) else {
        fact.unknown(&None, line);
        return Ok(fact);
    };
    let meta = Some(Meta {
        uuid: step_index.to_string(),
        timestamp,
        ..Meta::default()
    });
    let (Some(kind), Some(status), Some(_source)) = (
        record.optional_text("type"),
        record.optional_text("status"),
        record.optional_text("source"),
    ) else {
        fact.unknown(&meta, line);
        return Ok(fact);
    };

    match kind.as_str() {
        "USER_INPUT" => match record.optional_text("content") {
            Some(content) => user_input(&mut fact, &meta, &content),
            None => fact.unknown(&meta, line),
        },
        "PLANNER_RESPONSE" => {
            planner(&mut fact, &meta, record, step_index, &status, line, work)?;
        }
        "ERROR_MESSAGE" => fact.push(
            Event::Error {
                message: record.text("error"),
            },
            &meta,
        ),
        "SYSTEM_MESSAGE" | "CHECKPOINT" => fact.push(
            Event::SystemMessage {
                kind: (if kind == "CHECKPOINT" {
                    "compaction"
                } else {
                    "system"
                })
                .into(),
                text: record.text("content"),
            },
            &meta,
        ),
        "EPHEMERAL_MESSAGE" | "CONVERSATION_HISTORY" | "DIRECTORY_RULES" => {
            fact.ignored(&meta, &kind, line);
        }
        "GENERIC" | "VIEW_FILE" | "RUN_COMMAND" | "GREP_SEARCH" | "CODE_ACTION"
        | "LIST_DIRECTORY" | "READ_URL_CONTENT" | "SEARCH_WEB" | "MCP_TOOL" | "INVOKE_SUBAGENT" => {
            let Some(content) = record.optional_text("content") else {
                fact.unknown(&meta, line);
                return Ok(fact);
            };
            let state = match status.as_str() {
                "DONE" => "completed",
                "RUNNING" => "pending",
                "ERROR" | "INVALID" => "failed",
                _ => {
                    fact.unknown(&meta, line);
                    return Ok(fact);
                }
            };
            fact.push(
                Event::ToolCallUpdate(ToolCallUpdate {
                    tool_call_id: step_index.to_string(),
                    status: state.into(),
                    content,
                    ..ToolCallUpdate::default()
                }),
                &meta,
            );
        }
        _ => fact.unknown(&meta, line),
    }
    Ok(fact)
}

fn user_input(fact: &mut Fact, meta: &Option<Meta>, content: &str) {
    let mut text = content;
    let mut context = "";
    let leading = text.trim_start_matches([' ', '\t', '\r', '\n']);
    if let Some(request) = leading.strip_prefix("<USER_REQUEST>") {
        if let Some(end) = request.rfind("</USER_REQUEST>") {
            text = request[..end].trim_matches([' ', '\t', '\r', '\n']);
            context =
                request[end + "</USER_REQUEST>".len()..].trim_matches([' ', '\t', '\r', '\n']);
        } else {
            text = request.trim_matches([' ', '\t', '\r', '\n']);
        }
    }
    if ring(text) {
        fact.push(
            Event::SystemMessage {
                kind: "swarm_ring".into(),
                text: text.into(),
            },
            meta,
        );
    } else {
        fact.push(Event::UserMessageChunk { text: text.into() }, meta);
    }
    if !context.is_empty() {
        fact.push(
            Event::SystemMessage {
                kind: "context".into(),
                text: context.into(),
            },
            meta,
        );
    }
}

fn planner(
    fact: &mut Fact,
    meta: &Option<Meta>,
    record: &Value,
    step_index: i64,
    status: &str,
    line: &[u8],
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    let mut has_unknown = false;
    let mut replied = false;
    let mut has_tool_call = false;
    for field in ["thinking", "content"] {
        work.check()?;
        if record.get(field).filter(|value| !value.is_null()).is_some() {
            if let Some(text) = record.optional_text(field) {
                if !text.is_empty() {
                    fact.push(
                        if field == "thinking" {
                            Event::AgentThoughtChunk { text }
                        } else {
                            Event::AgentMessageChunk { text }
                        },
                        meta,
                    );
                    replied |= field == "content";
                }
            } else {
                has_unknown = true;
            }
        }
    }
    if let Some(raw) = record.get("tool_calls").filter(|value| !value.is_null()) {
        if let Some(calls) = raw.as_array() {
            for (index, call) in calls.iter().enumerate() {
                work.check()?;
                let Some(call) = object(call) else {
                    has_unknown = true;
                    continue;
                };
                let (Some(name), Some(input)) = (call.optional_text("name"), call.get("args"))
                else {
                    has_unknown = true;
                    continue;
                };
                if !input.is_object() {
                    has_unknown = true;
                    continue;
                }
                let Some(call_id) = index
                    .checked_add(1)
                    .and_then(|number| i64::try_from(number).ok())
                    .and_then(|offset| step_index.checked_add(offset))
                else {
                    has_unknown = true;
                    continue;
                };
                fact.push(
                    Event::ToolCall(ToolCall {
                        tool_call_id: call_id.to_string(),
                        name,
                        status: "pending".into(),
                        input: input.clone(),
                        ..ToolCall::default()
                    }),
                    meta,
                );
                has_tool_call = true;
            }
        } else {
            has_unknown = true;
        }
    }
    if has_unknown {
        fact.unknown(meta, line);
    } else if fact.0.is_empty() {
        fact.ignored(meta, "PLANNER_RESPONSE", line);
    } else if replied && !has_tool_call && status == "DONE" {
        fact.push(
            Event::TurnEnded {
                duration_ms: None,
                reason: "completed".into(),
            },
            meta,
        );
    }
    Ok(())
}
