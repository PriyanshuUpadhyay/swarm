//! Owned AGY line facts keep native event order and bounded numeric inputs.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::claude_meta::{event, ring};
use super::native_json::{Fields, object};
use super::{
    Answer, Event, Meta, NormalizedEvent, Question, QuestionOption, ToolCall, ToolCallUpdate, Usage,
};
use crate::view::DiffHunk;
use crate::view::transcript::source::SnapshotError;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Default)]
pub(crate) struct ReaderContext {
    session_id: String,
    open_questions: HashSet<i64>,
    open_edits: HashMap<i64, PendingEdit>,
}

#[derive(Debug, Clone)]
struct PendingEdit {
    path: String,
    hunks: Vec<DiffHunk>,
}

impl ReaderContext {
    pub(crate) fn new(session_id: &str) -> Self {
        Self {
            session_id: session_id.to_owned(),
            ..Self::default()
        }
    }

    pub(crate) fn project(
        &mut self,
        mut fact: Fact,
    ) -> Result<Vec<NormalizedEvent>, SnapshotError> {
        if fact.token_overflow {
            return Err(SnapshotError::NativeTokenOverflow);
        }
        for id in fact.question_ids {
            self.open_questions.insert(id);
        }
        for (id, edit) in fact.edits {
            self.open_edits.insert(id, edit);
        }
        if let Some((step, meta, content, status)) = fact.tool_result {
            if self.open_questions.remove(&step) && status == "completed" {
                let answers = crate::question::parse_answers_json(&content)
                    .map(|pairs| {
                        pairs
                            .into_iter()
                            .map(|(question, answer)| Answer { question, answer })
                            .collect()
                    })
                    .unwrap_or_else(|| {
                        vec![Answer {
                            question: String::new(),
                            answer: content,
                        }]
                    });
                fact.events.push(event(
                    &meta,
                    Event::ElicitationResult {
                        tool_call_id: step.to_string(),
                        answers,
                    },
                ));
            } else {
                let edit = (status == "completed")
                    .then(|| self.open_edits.remove(&step))
                    .flatten();
                if status != "completed" {
                    self.open_edits.remove(&step);
                }
                fact.events.push(event(
                    &meta,
                    Event::ToolCallUpdate(ToolCallUpdate {
                        tool_call_id: step.to_string(),
                        status,
                        content,
                        ..ToolCallUpdate::default()
                    }),
                ));
                if let Some(edit) = edit
                    && !edit.hunks.is_empty()
                {
                    fact.events.push(event(
                        &meta,
                        Event::ToolDiff(crate::view::Diff {
                            tool_call_id: step.to_string(),
                            path: edit.path,
                            old_path: None,
                            hunks: edit.hunks,
                        }),
                    ));
                }
            }
        }
        super::set_session(&mut fact.events, &self.session_id);
        Ok(fact.events)
    }
}

#[derive(Debug, Default)]
pub(crate) struct Fact {
    events: Vec<NormalizedEvent>,
    token_overflow: bool,
    question_ids: Vec<i64>,
    edits: Vec<(i64, PendingEdit)>,
    tool_result: Option<(i64, Option<Meta>, String, String)>,
}

impl Fact {
    fn push(&mut self, event_kind: Event, meta: &Option<Meta>) {
        self.events.push(event(meta, event_kind));
    }

    fn unknown(&mut self, meta: &Option<Meta>, line: &[u8]) {
        self.events.push(super::claude_meta::unknown(line, meta));
    }

    fn ignored(&mut self, meta: &Option<Meta>, kind: &str, line: &[u8]) {
        self.events
            .push(super::claude_meta::ignored(kind, line, meta));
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

pub(crate) fn parse_fact(line: &[u8]) -> Fact {
    let mut fact = Fact::default();
    let raw = serde_json::from_slice::<Value>(line).ok();
    let Some(record) = raw.as_ref().and_then(object) else {
        fact.unknown(&None, line);
        return fact;
    };
    let (Some(step_index), Some(timestamp)) = (
        record.token("step_index"),
        record.optional_text("created_at"),
    ) else {
        fact.unknown(&None, line);
        return fact;
    };
    let meta = Some(Meta {
        uuid: step_index.to_string(),
        timestamp,
        ..Meta::default()
    });
    let (Some(kind), Some(status), Some(source)) = (
        record.optional_text("type"),
        record.optional_text("status"),
        record.optional_text("source"),
    ) else {
        fact.unknown(&meta, line);
        return fact;
    };

    match kind.as_str() {
        "USER_INPUT" => match record.optional_text("content") {
            Some(content) => user_input(&mut fact, &meta, &content),
            None => fact.unknown(&meta, line),
        },
        "PLANNER_RESPONSE" => {
            planner(&mut fact, &meta, record, step_index, &status, line);
        }
        "ERROR_MESSAGE" => fact.push(
            Event::Error {
                message: record.text("error"),
            },
            &meta,
        ),
        "SYSTEM_MESSAGE" | "CHECKPOINT" => {
            let text = record.text("content");
            let system_kind = if kind == "CHECKPOINT" {
                "compaction"
            } else if source == "SYSTEM_SDK"
                && text
                    .contains("The following system message was injected by a PreInvocation hook:")
            {
                "injected"
            } else {
                "system"
            };
            fact.push(
                Event::SystemMessage {
                    kind: system_kind.into(),
                    text,
                },
                &meta,
            );
        }
        "EPHEMERAL_MESSAGE" | "CONVERSATION_HISTORY" | "DIRECTORY_RULES" => {
            fact.ignored(&meta, &kind, line);
        }
        "GENERIC" | "VIEW_FILE" | "RUN_COMMAND" | "GREP_SEARCH" | "CODE_ACTION"
        | "LIST_DIRECTORY" | "READ_URL_CONTENT" | "SEARCH_WEB" | "MCP_TOOL" | "INVOKE_SUBAGENT" => {
            let Some(content) = record.optional_text("content") else {
                fact.unknown(&meta, line);
                return fact;
            };
            let state = match status.as_str() {
                "DONE" => "completed",
                "RUNNING" => "pending",
                "ERROR" | "INVALID" => "failed",
                _ => {
                    fact.unknown(&meta, line);
                    return fact;
                }
            };
            fact.tool_result = Some((step_index, meta, content, state.into()));
        }
        _ => fact.unknown(&meta, line),
    }
    fact
}

/// Unwraps AGY's `<USER_REQUEST>...</USER_REQUEST>` envelope into `(request, trailing_context)`.
pub(crate) fn user_request(content: &str) -> (&str, &str) {
    let leading = content.trim_start_matches([' ', '\t', '\r', '\n']);
    if let Some(request) = leading.strip_prefix("<USER_REQUEST>") {
        if let Some(end) = request.rfind("</USER_REQUEST>") {
            return (
                request[..end].trim_matches([' ', '\t', '\r', '\n']),
                request[end + "</USER_REQUEST>".len()..].trim_matches([' ', '\t', '\r', '\n']),
            );
        }
        return (request.trim_matches([' ', '\t', '\r', '\n']), "");
    }
    (content, "")
}

fn user_input(fact: &mut Fact, meta: &Option<Meta>, content: &str) {
    let (text, context) = user_request(content);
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
) {
    let mut has_unknown = false;
    let mut replied = false;
    let mut has_tool_call = false;
    if let Some(model) = record
        .optional_text("model")
        .filter(|value| !value.is_empty())
    {
        fact.push(
            Event::SessionInfo {
                kind: "model".into(),
                value: model,
            },
            meta,
        );
    }
    planner_usage(fact, meta, record);
    for field in ["thinking", "content"] {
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
                let swarm_mcp_args = (name == "call_mcp_tool")
                    .then(|| object(input))
                    .flatten()
                    .filter(|obj| {
                        obj.text("ServerName") == "swarm"
                            && obj.text("ToolName") == crate::question::TOOL_NAME
                    })
                    .and_then(|obj| obj.get("Arguments"));
                if name == "ask_question"
                    || crate::question::is_swarm_question_tool(&name)
                    || swarm_mcp_args.is_some()
                {
                    let question_input = swarm_mcp_args.unwrap_or(input);
                    fact.question_ids.push(call_id);
                    fact.push(
                        Event::Elicitation {
                            tool_call_id: call_id.to_string(),
                            questions: agy_questions(question_input),
                        },
                        meta,
                    );
                } else {
                    if name == "edit_file"
                        && let Some(edit) = pending_edit(input)
                    {
                        fact.edits.push((call_id, edit));
                    }
                    let group_part = super::groups::agy_part(&name, object(input));
                    fact.push(
                        Event::ToolCall(ToolCall {
                            tool_call_id: call_id.to_string(),
                            name,
                            status: "pending".into(),
                            input: input.clone(),
                            group: group_part.map(|_| super::groups::READ_SEARCH.into()),
                            group_part: group_part.map(str::to_owned),
                        }),
                        meta,
                    );
                }
                has_tool_call = true;
            }
        } else {
            has_unknown = true;
        }
    }
    if has_unknown {
        fact.unknown(meta, line);
    } else if fact.events.is_empty() {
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
}

fn planner_usage(fact: &mut Fact, meta: &Option<Meta>, record: &Value) {
    let input = record.token("input_tokens");
    let output = record.token("output_tokens");
    let cache_read = record.token("cache_read_tokens");
    if input.is_none() && output.is_none() && cache_read.is_none() {
        return;
    }
    let context = match (input, cache_read) {
        (Some(input), Some(read)) => {
            let sum = input.checked_add(read);
            fact.token_overflow = sum.is_none();
            sum
        }
        (Some(input), None) => Some(input),
        (None, Some(read)) => Some(read),
        (None, None) => None,
    };
    fact.push(
        Event::Usage(Usage {
            source: "agy".into(),
            kind: "context".into(),
            context_tokens: context,
            context_capacity_tokens: None,
            input_tokens: input,
            output_tokens: output,
            cache_read_tokens: cache_read,
            cache_write_tokens: None,
            session_input_tokens: None,
            session_output_tokens: None,
            cost_usd: None,
            cost_completeness: "unknown".into(),
        }),
        meta,
    );
}

fn agy_questions(input: &Value) -> Vec<Question> {
    let Some(items) = input.array("questions") else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(object)
        .map(|item| {
            let options = item
                .array("options")
                .unwrap_or_default()
                .iter()
                .filter_map(|raw| {
                    if let Some(label) = raw.as_str() {
                        Some(QuestionOption {
                            label: label.into(),
                            description: String::new(),
                        })
                    } else {
                        let opt = object(raw)?;
                        Some(QuestionOption {
                            label: opt.text("label"),
                            description: opt.text("description"),
                        })
                    }
                })
                .collect();
            let multi_select = item.boolean("is_multi_select") == Some(true)
                || item.boolean("multi_select") == Some(true)
                || item.boolean("multiSelect") == Some(true);
            Question {
                question: item.text("question"),
                header: item.text("header"),
                multi_select,
                options,
            }
        })
        .collect()
}

fn pending_edit(input: &Value) -> Option<PendingEdit> {
    let path = input
        .optional_text("Path")
        .filter(|path| !path.is_empty())?;
    let mut pairs = Vec::new();
    if let Some(edits) = input.array("Edits") {
        for raw in edits {
            if let Some(edit) = object(raw)
                && let (Some(target), Some(replacement)) = (
                    edit.optional_text("Target"),
                    edit.optional_text("Replacement"),
                )
            {
                pairs.push((target, replacement));
            }
        }
    } else if let (Some(target), Some(replacement)) = (
        input.optional_text("Target"),
        input.optional_text("Replacement"),
    ) {
        pairs.push((target, replacement));
    }
    let hunks: Vec<DiffHunk> = pairs
        .into_iter()
        .map(|(target, replacement)| {
            let old: Vec<String> = target.lines().map(|line| format!("-{line}")).collect();
            let new: Vec<String> = replacement.lines().map(|line| format!("+{line}")).collect();
            let old_lines = old.len() as i64;
            let new_lines = new.len() as i64;
            let mut lines = old;
            lines.extend(new);
            DiffHunk {
                old_start: 1,
                old_lines,
                new_start: 1,
                new_lines,
                lines,
            }
        })
        .filter(|hunk| !hunk.lines.is_empty())
        .collect();
    (!hunks.is_empty()).then_some(PendingEdit { path, hunks })
}
