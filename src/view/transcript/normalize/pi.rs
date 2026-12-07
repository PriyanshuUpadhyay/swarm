//! Pi facts own one native line and need no reader history.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::claude_meta::event;
use super::native_json::{Fields, object};
use super::pi_text;
use super::{
    Answer, Event, Meta, NormalizedEvent, Question, QuestionOption, SnapshotError, ToolCall,
    ToolCallUpdate, Usage, Work,
};
use crate::view::transcript::{ChildState, PI_CHILD_SLOTS, SUBAGENT_TOOL};
use serde_json::Value;

/// Swarm's Pi question tool (src/bus/pi_live.ts), shown like Claude's AskUserQuestion.
const QUESTION_TOOL: &str = "ask_user_question";

fn child_results(
    fact: &mut Fact,
    item: &Value,
    expected_call: Option<&str>,
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    let Some(details) = item.object("details") else {
        return Ok(());
    };
    let call = details.text("callId");
    if details.integer("v") != Some(1)
        || call.is_empty()
        || expected_call.is_some_and(|id| id != call)
    {
        return Ok(());
    }
    let Some(results) = details
        .array("results")
        .filter(|items| items.len() <= PI_CHILD_SLOTS)
    else {
        return Ok(());
    };

    let mut states = [None; PI_CHILD_SLOTS];
    for raw in results {
        work.check()?;
        let Some(result) = object(raw) else {
            return Ok(());
        };
        let Some(slot) = result
            .integer("slot")
            .filter(|n| (1..=PI_CHILD_SLOTS as i64).contains(n))
        else {
            return Ok(());
        };

        let state = result
            .get("state")
            .and_then(|raw| serde_json::from_value::<ChildState>(raw.clone()).ok());
        if let Some(state) = state
            && states[slot as usize - 1].replace(state).is_some()
        {
            return Ok(());
        }
    }

    if states.iter().any(Option::is_some) {
        fact.push(Event::PiChildResults {
            tool_call_id: call,
            states,
        });
    }
    Ok(())
}

#[derive(Debug, Default)]
pub(crate) struct Fact {
    meta: Option<Meta>,
    events: Vec<NormalizedEvent>,
    token_overflow: bool,
}

impl Fact {
    pub(super) fn push(&mut self, event_kind: Event) {
        self.events.push(event(&self.meta, event_kind));
    }

    pub(super) fn push_with_meta(&mut self, event_kind: Event, meta: Option<Meta>) {
        self.events.push(event(&meta, event_kind));
    }

    pub(super) fn child_meta(&self) -> Option<Meta> {
        self.meta.clone().map(|mut meta| {
            meta.parent_uuid = Some(meta.uuid.clone());
            meta
        })
    }

    fn unknown(&mut self, line: &[u8]) {
        self.events
            .push(super::claude_meta::unknown(line, &self.meta));
    }

    fn ignored(&mut self, kind: &str, line: &[u8]) {
        self.events
            .push(super::claude_meta::ignored(kind, line, &self.meta));
    }

    pub(crate) fn project(
        mut self,
        session_id: &str,
    ) -> Result<Vec<NormalizedEvent>, SnapshotError> {
        if self.token_overflow {
            return Err(SnapshotError::NativeTokenOverflow);
        }
        super::set_session(&mut self.events, session_id);
        Ok(self.events)
    }
}

pub(crate) fn session_id_from_path(path: &str) -> String {
    let name = path.trim_end_matches('/').rsplit('/').next().unwrap_or("");
    name.strip_suffix(".jsonl")
        .and_then(|stem| stem.rsplit_once('_'))
        .map(|(_, id)| id.to_owned())
        .unwrap_or_default()
}

pub(crate) fn parse_fact(line: &[u8], work: &mut dyn Work) -> Result<Fact, SnapshotError> {
    work.check()?;
    let mut fact = Fact::default();
    let raw = serde_json::from_slice::<Value>(line).ok();
    let Some(record) = raw.as_ref().and_then(object) else {
        fact.unknown(line);
        return Ok(fact);
    };
    fact.meta = Some(Meta {
        uuid: record.text("id"),
        timestamp: record.text("timestamp"),
        parent_uuid: record.optional_text("parentId"),
        ..Meta::default()
    });
    let kind = record.text("type");
    match kind.as_str() {
        "session" | "model_change" | "session_info" => {
            let (kind, key) = match kind.as_str() {
                "session" => ("cwd", "cwd"),
                "model_change" => ("model", "modelId"),
                _ => ("title", "name"),
            };
            fact.push(Event::SessionInfo {
                kind: kind.into(),
                value: record.text(key),
            });
        }
        "compaction" | "branch_summary" => fact.push(Event::SystemMessage {
            kind,
            text: record.text("summary"),
        }),
        "custom_message" => {
            if record.text("customType") == "swarm-pi-subagents" {
                child_results(&mut fact, record, None, work)?;
            }
            // pi-processes writes its notice for the model as XML, and a summary line for people.
            let summary = (record.text("customType") == "ad-process:notification")
                .then(|| record.object("details")?.optional_text("summary"))
                .flatten();
            let text = match summary {
                Some(summary) => summary,
                None => pi_text::join_text(record.get("content"), work)?,
            };
            fact.push(Event::SystemMessage {
                kind: (if record.boolean("display") == Some(true) {
                    "custom_message"
                } else {
                    "injected"
                })
                .into(),
                text,
            });
            if record.boolean("display") == Some(true) {
                pi_text::append_images(&mut fact, record.get("content"), "custom", work)?;
            }
        }
        "thinking_level_change"
        | "custom"
        | "label"
        | "context_edit"
        | "usage"
        | "session_state"
        | "agent_status"
        | "git_state"
        | "child_usage_attribution"
        | "service_tier_change" => {
            fact.ignored(&kind, line);
        }
        "message" => {
            if let Some(message) = record.object("message") {
                parse_message(&mut fact, message, line, work)?;
            } else {
                fact.unknown(line);
            }
        }
        _ => fact.unknown(line),
    }
    if fact.events.is_empty() {
        fact.unknown(line);
    }
    Ok(fact)
}

fn parse_message(
    fact: &mut Fact,
    message: &Value,
    line: &[u8],
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    let role = message.text("role");
    let content = message.get("content");
    match role.as_str() {
        "user" => {
            let text = pi_text::join_text(content, work)?;
            if !text.is_empty() && !pi_text::append_skill(fact, &text, work)? {
                if super::claude_meta::ring(&text) {
                    fact.push(Event::SystemMessage {
                        kind: "swarm_ring".into(),
                        text,
                    });
                } else {
                    fact.push(Event::UserMessageChunk { text });
                }
            }
            pi_text::append_images(fact, content, "user", work)?;
        }
        "assistant" => parse_assistant(fact, message, line, work)?,
        "toolResult" if message.text("toolName") == QUESTION_TOOL => {
            // Swarm's Pi question tool keeps the owner's answer, or null, in its details.
            let answer = match message
                .object("details")
                .and_then(|d| d.optional_text("answer"))
            {
                Some(answer) => answer,
                None => pi_text::join_text(content, work)?,
            };
            fact.push(Event::ElicitationResult {
                tool_call_id: message.text("toolCallId"),
                answers: vec![Answer {
                    question: "".into(),
                    answer,
                }],
            });
        }
        "toolResult" => {
            if message.text("toolName") == SUBAGENT_TOOL {
                child_results(fact, message, Some(&message.text("toolCallId")), work)?;
            }
            let text = pi_text::join_text(content, work)?;
            fact.push(Event::ToolCallUpdate(ToolCallUpdate {
                tool_call_id: message.text("toolCallId"),
                status: (if message.boolean("isError") == Some(true) {
                    "failed"
                } else {
                    "completed"
                })
                .into(),
                content: text,
                ..ToolCallUpdate::default()
            }));
            pi_text::append_images(fact, content, "tool", work)?;
        }
        "bashExecution" => {
            fact.push(Event::SystemMessage {
                kind: "shell_input".into(),
                text: format!("<bash-input>{}</bash-input>", message.text("command")),
            });
            let output = message.text("output");
            let text = match message.integer("exitCode") {
                Some(code) => format!(
                    "<bash-stdout>{output}</bash-stdout><bash-exit-code>{code}</bash-exit-code>"
                ),
                None => format!("<bash-stdout>{output}</bash-stdout>"),
            };
            fact.push_with_meta(
                Event::SystemMessage {
                    kind: "shell_output".into(),
                    text,
                },
                fact.child_meta(),
            );
        }
        "system" | "custom" | "branchSummary" | "compactionSummary" => {
            fact.ignored(&format!("message/{role}"), line);
        }
        _ => fact.unknown(line),
    }
    Ok(())
}

fn parse_assistant(
    fact: &mut Fact,
    message: &Value,
    line: &[u8],
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    let model = message.text("model");
    if !model.is_empty() {
        fact.push(Event::SessionInfo {
            kind: "model".into(),
            value: model,
        });
    }
    if let Some(usage) = message.object("usage") {
        let input = usage.token("input");
        let read = usage.token("cacheRead");
        let write = usage.token("cacheWrite");
        let context = match (input, read, write) {
            (Some(input), Some(read), Some(write)) => {
                let sum = input
                    .checked_add(read)
                    .and_then(|sum| sum.checked_add(write));
                fact.token_overflow = sum.is_none();
                sum
            }
            _ => None,
        };
        fact.push(Event::Usage(Usage {
            source: "pi".into(),
            kind: "context".into(),
            context_tokens: context,
            context_capacity_tokens: None,
            input_tokens: input,
            output_tokens: usage.token("output"),
            cache_read_tokens: read,
            cache_write_tokens: write,
            session_input_tokens: None,
            session_output_tokens: None,
            cost_usd: None,
            cost_completeness: "unknown".into(),
        }));
    }
    let mut called_tool = false;
    let mut has_unknown = false;
    let mut wrote_text = false;
    if let Some(content) = message.array("content") {
        for raw in content {
            work.check()?;
            let Some(block) = object(raw) else {
                has_unknown = true;
                continue;
            };
            match block.text("type").as_str() {
                "text" => {
                    let text = block.text("text");
                    if !text.is_empty() {
                        let text = if wrote_text {
                            format!("\n\n{text}")
                        } else {
                            text
                        };
                        fact.push(Event::AgentMessageChunk { text });
                        wrote_text = true;
                    }
                }
                "thinking" => {
                    let text = block.text("thinking");
                    fact.push(Event::AgentThoughtChunk { text });
                }
                "toolCall" if block.text("name") == QUESTION_TOOL => {
                    let args = block.object("arguments");
                    let question = args
                        .as_ref()
                        .map(|a| a.text("question"))
                        .unwrap_or_default();
                    let mut options = Vec::new();
                    for raw in args
                        .as_ref()
                        .and_then(|a| a.array("choices"))
                        .unwrap_or_default()
                    {
                        work.check()?;
                        if let Some(label) = raw.as_str() {
                            options.push(QuestionOption {
                                label: label.into(),
                                description: String::new(),
                            });
                        }
                    }
                    fact.push(Event::Elicitation {
                        tool_call_id: block.text("id"),
                        questions: vec![Question {
                            question,
                            header: "".into(),
                            multi_select: false,
                            options,
                        }],
                    });
                    called_tool = true;
                }
                "toolCall" => {
                    let input = block.get("arguments").cloned().unwrap_or_default();
                    fact.push(Event::ToolCall(ToolCall {
                        tool_call_id: block.text("id"),
                        name: block.text("name"),
                        status: "pending".into(),
                        input,
                        ..ToolCall::default()
                    }));
                    called_tool = true;
                }
                _ => has_unknown = true,
            }
        }
    } else if message
        .get("content")
        .filter(|value| !value.is_null())
        .is_some()
    {
        has_unknown = true;
    }
    if has_unknown {
        fact.unknown(line);
    }
    let stop = message.text("stopReason");
    let error = message.text("errorMessage");
    let user_abort = stop == "error"
        && matches!(
            error.as_str(),
            "This operation was aborted" | "Operation aborted"
        );
    if stop == "error" && !user_abort {
        fact.push(Event::Error { message: error });
        fact.push(Event::TurnEnded {
            duration_ms: None,
            reason: "aborted".into(),
        });
    } else if user_abort || stop == "aborted" {
        fact.push(Event::TurnEnded {
            duration_ms: None,
            reason: "aborted".into(),
        });
    } else if !called_tool && matches!(stop.as_str(), "stop" | "length") {
        fact.push(Event::TurnEnded {
            duration_ms: None,
            reason: "completed".into(),
        });
    }
    Ok(())
}
