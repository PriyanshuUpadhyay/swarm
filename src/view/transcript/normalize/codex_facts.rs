//! Parsed facts have no reader history and are never a wire type.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::super::CONTEXT_COMPACTED;
use super::codex_questions::{self, QuestionOutput};
use super::native_json::{Fields, object};
use super::{Event, Meta, NormalizedEvent, SnapshotError, ToolCall, Usage, Work};
use serde_json::Value;

#[derive(Debug)]
pub(crate) struct Fact<'a> {
    pub(super) raw: &'a [u8],
    pub(super) meta: Option<Meta>,
    pub(super) source_kind: String,
    pub(super) actions: Vec<Action>,
}

#[derive(Debug)]
pub(super) enum Action {
    Event(NormalizedEvent),
    Open {
        call_id: String,
        ids: Vec<String>,
        event: NormalizedEvent,
    },
    Output {
        call_id: String,
        question: QuestionOutput,
        event: NormalizedEvent,
        tail: Vec<NormalizedEvent>,
    },
}

impl Fact<'_> {
    pub(super) fn mark_mirrors(&mut self, start: usize) {
        for action in &mut self.actions[start..] {
            match action {
                Action::Event(event) | Action::Open { event, .. } => event.codex_mirror = true,
                Action::Output { event, tail, .. } => {
                    event.codex_mirror = true;
                    for event in tail {
                        event.codex_mirror = true;
                    }
                }
            }
        }
    }
    pub(super) fn call(&mut self, id: &str, name: &str, status: &str, input: Value) {
        self.push(Event::ToolCall(ToolCall {
            tool_call_id: id.into(),
            name: name.into(),
            status: status.into(),
            input,
            ..ToolCall::default()
        }));
    }

    pub(super) fn compaction(&mut self) {
        self.push(Event::SystemMessage {
            kind: "compaction".into(),
            text: CONTEXT_COMPACTED.into(),
        });
    }

    pub(super) fn review_mode(&mut self, entered: bool, hint: &str) {
        let text = if !entered {
            "Exited review mode".into()
        } else if hint.is_empty() {
            "Entered review mode".into()
        } else {
            format!("Entered review mode: {hint}")
        };

        self.push(Event::SystemMessage {
            kind: "review_mode".into(),
            text,
        });
    }

    pub(super) fn push(&mut self, event: Event) {
        self.actions.push(Action::Event(event.into()));
    }
    pub(super) fn unknown(&self) -> NormalizedEvent {
        Event::Unknown {
            raw: String::from_utf8_lossy(self.raw).into_owned(),
        }
        .into()
    }
    pub(super) fn ignored(&self, kind: &str) -> NormalizedEvent {
        Event::Ignored {
            kind: kind.into(),
            raw: String::from_utf8_lossy(self.raw).into_owned(),
        }
        .into()
    }
    pub(super) fn push_unknown(&mut self) {
        self.actions.push(Action::Event(self.unknown()));
    }
    pub(super) fn push_ignored(&mut self, kind: &str) {
        self.actions.push(Action::Event(self.ignored(kind)));
    }
}

pub(super) fn parse<'a>(line: &'a [u8], work: &mut dyn Work) -> Result<Fact<'a>, SnapshotError> {
    work.check()?;
    let mut fact = Fact {
        raw: line,
        meta: None,
        source_kind: String::new(),
        actions: Vec::new(),
    };

    let raw = serde_json::from_slice::<Value>(line).ok();
    let Some(record) = raw.as_ref().and_then(object) else {
        fact.push_unknown();
        return Ok(fact);
    };

    let record_type = record.text("type");
    let payload = record.object("payload");
    let id = payload
        .as_ref()
        .map(|obj| obj.text("id"))
        .unwrap_or_default();
    fact.meta = Some(Meta {
        session_id: if record_type == "session_meta" {
            id.clone()
        } else {
            String::new()
        },
        uuid: id,
        timestamp: record.text("timestamp"),
        ..Meta::default()
    });

    if matches!(
        record_type.as_str(),
        "token_usage_record"
            | "world_state"
            | "inter_agent_communication_metadata"
            | "inter_agent_communication"
            | "security_risk_score"
            | "dynamic_tools_updated"
            | "realtime_item"
    ) {
        fact.push_ignored(&record_type);
        return Ok(fact);
    }

    let Some(payload) = payload else {
        fact.push_unknown();
        return Ok(fact);
    };
    let kind = payload.text("type");
    fact.source_kind = format!("{record_type}/{kind}");
    match record_type.as_str() {
        "session_meta" | "turn_context" => {
            for key in ["model", "cwd"] {
                if let Some(value) = payload.optional_text(key) {
                    fact.push(Event::SessionInfo {
                        kind: key.into(),
                        value,
                    });
                }
            }
            if fact.actions.is_empty() {
                fact.push_ignored(&record_type);
            }
        }

        "event_msg" => event_message(&mut fact, payload, &kind, work)?,
        "compacted" => fact.push(Event::SystemMessage {
            kind: "compaction".into(),
            text: payload.text("message"),
        }),
        "retained_context" => fact.push_ignored(&format!("retained_context/{kind}")),
        "response_item" => match kind.as_str() {
            "ghost_snapshot" | "additional_tools" | "configuration_update" => {
                fact.push_ignored(&kind)
            }
            "message" => message(&mut fact, payload, work)?,
            "reasoning" => reasoning(&mut fact, payload, work)?,
            "image_generation_call" => image_generation(&mut fact, payload, "id"),
            "compaction" | "compaction_summary" | "context_compaction" => {
                let start = fact.actions.len();
                fact.compaction();
                fact.mark_mirrors(start);
            }

            "agent_message" => {
                for raw in payload.array("content").unwrap_or_default() {
                    work.check()?;
                    if let Some(part) = object(raw)
                        && part.text("type") == "input_text"
                    {
                        fact.push(Event::AgentMessageChunk {
                            text: part.text("text"),
                        });
                    }
                }
                if fact.actions.is_empty() {
                    fact.push_ignored("response_item/agent_message");
                }
            }
            _ => {
                if !super::codex_tools::append(&mut fact, payload, &kind, work)? {
                    fact.push_unknown();
                }
            }
        },
        _ => fact.push_unknown(),
    }

    Ok(fact)
}

fn event_message(
    fact: &mut Fact<'_>,
    payload: &Value,
    kind: &str,
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    match kind {
        "agent_reasoning" => fact.push(Event::AgentThoughtChunk {
            text: payload.text("text"),
        }),
        "agent_reasoning_raw_content" => fact.push(Event::AgentThoughtPart {
            text: payload.text("text"),
        }),
        "task_started" => fact.push(Event::TurnStarted),

        "task_complete" | "turn_aborted" => fact.push(Event::TurnEnded {
            duration_ms: payload.integer("duration_ms"),
            reason: (if kind == "task_complete" {
                "completed"
            } else {
                "aborted"
            })
            .into(),
        }),

        "context_compacted" => fact.push(Event::SystemMessage {
            kind: "compaction".into(),
            text: payload.text("message"),
        }),
        "token_count" => {
            if let Some(info) = payload.object("info")
                && let Some(last) = info.object("last_token_usage")
            {
                let total = info.object("total_token_usage");
                fact.push(Event::Usage(Usage {
                    source: "codex".into(),
                    kind: "context".into(),
                    context_tokens: last.token("total_tokens"),
                    context_capacity_tokens: info.token("model_context_window"),
                    input_tokens: last.token("input_tokens"),
                    output_tokens: last.token("output_tokens"),
                    cache_read_tokens: last.token("cached_input_tokens"),
                    cache_write_tokens: last.token("cache_write_input_tokens"),
                    session_input_tokens: total.as_ref().and_then(|obj| obj.token("input_tokens")),
                    session_output_tokens: total
                        .as_ref()
                        .and_then(|obj| obj.token("output_tokens")),
                    cost_usd: None,
                    cost_completeness: "unknown".into(),
                }));
                return Ok(());
            }
            fact.push_ignored("event_msg/token_count");
        }

        "error" => fact.push(Event::Error {
            message: payload.text("message"),
        }),
        "entered_review_mode" | "exited_review_mode" => {
            fact.review_mode(
                kind == "entered_review_mode",
                &payload.text("user_facing_hint"),
            );
        }

        "item_completed" => super::codex_items::append(fact, payload, work)?,
        "patch_apply_end" => super::codex_changes::append(fact, payload, "call_id", work)?,
        "sub_agent_activity" => subagent_activity(fact, payload),
        "image_generation_end" => {
            let start = fact.actions.len();
            image_generation(fact, payload, "call_id");
            fact.mark_mirrors(start);
        }

        "thread_rolled_back" => {
            if let Some(turns) = payload.token("num_turns") {
                fact.push(Event::ThreadRolledBack { num_turns: turns });
            } else {
                fact.push_unknown();
            }
        }
        // Older logs keep Codex's own command parse only on the end event.
        "exec_command_end" => {
            explore_mark(fact, payload, &payload.text("call_id"));
            if fact.actions.is_empty() {
                fact.push_ignored("event_msg/exec_command_end");
            }
        }
        "user_message"
        | "agent_message"
        | "mcp_tool_call_end"
        | "web_search_end"
        | "thread_settings_applied"
        | "thread_goal_updated" => fact.push_ignored(&format!("event_msg/{kind}")),
        _ => fact.push_unknown(),
    }

    Ok(())
}

/// Marks a call that Codex draws in an "Explored" group, from Codex's own `parsed_cmd`.
pub(super) fn explore_mark(fact: &mut Fact<'_>, item: &Value, call_id: &str) {
    let parsed: Vec<_> = item
        .array("parsed_cmd")
        .unwrap_or_default()
        .iter()
        .filter_map(object)
        .collect();
    if super::groups::codex_explores(&parsed) {
        fact.push(Event::ToolGroup {
            tool_call_id: call_id.into(),
            group: super::groups::EXPLORE.into(),
        });
    }
}

pub(super) fn subagent_activity(fact: &mut Fact<'_>, payload: &Value) {
    fact.push(Event::SubagentActivity {
        agent_thread_id: payload.text("agent_thread_id"),
        agent_path: payload.text("agent_path"),
        kind: payload.text("kind"),
    });
}

pub(super) fn image_generation(fact: &mut Fact<'_>, payload: &Value, id_field: &str) {
    fact.meta.get_or_insert_default().uuid = payload.text(id_field);
    fact.push(Event::Image {
        role: "agent".into(),
        media_type: "image".into(),
        text: Some(
            payload
                .optional_text("saved_path")
                .or_else(|| payload.optional_text("savedPath"))
                .unwrap_or_default(),
        ),
    });
}

fn message(fact: &mut Fact<'_>, payload: &Value, work: &mut dyn Work) -> Result<(), SnapshotError> {
    let role = payload.text("role");
    if role == "system" {
        fact.push_ignored("response_item/message/system");
        return Ok(());
    }

    let Some(content) = payload
        .array("content")
        .filter(|_| matches!(role.as_str(), "user" | "assistant" | "developer"))
    else {
        fact.push_unknown();
        return Ok(());
    };

    let is_context = role == "developer";
    let mut has_unknown = false;
    for raw in content {
        work.check()?;
        let part = object(raw);
        if let Some(part) = &part
            && part.text("type") == "input_image"
        {
            fact.push(Event::Image {
                role: (if role == "user" {
                    "user"
                } else if is_context {
                    "tool"
                } else {
                    "agent"
                })
                .into(),
                media_type: (codex_questions::media_type(part)),
                text: None,
            });
            continue;
        }

        let text = part.as_ref().and_then(|part| {
            let kind = part.text("type");
            if matches!(kind.as_str(), "input_text" | "output_text")
                || role == "user" && kind == "text"
            {
                part.optional_text("text")
            } else {
                None
            }
        });

        let Some(text) = text else {
            if !has_unknown {
                fact.push_unknown();
                has_unknown = true;
            }
            continue;
        };

        if is_context {
            fact.push(Event::SystemMessage {
                kind: role.clone(),
                text,
            });
        } else if role == "user" {
            user_text(fact, &text, work)?;
        } else {
            fact.push(Event::AgentMessageChunk { text });
        }
    }

    if fact.actions.is_empty() {
        fact.push_unknown();
    }
    Ok(())
}

pub(super) fn user_text(
    fact: &mut Fact<'_>,
    text: &str,
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    let trimmed = text.trim_start_matches([' ', '\t', '\r', '\n']);

    if let Some((call_id, answers)) = codex_questions::reply(trimmed, work)? {
        fact.push(Event::ElicitationResult {
            tool_call_id: call_id,
            answers,
        });
        return Ok(());
    }

    if trimmed.starts_with("<hook_prompt ") || trimmed.starts_with("<hook_prompt>") {
        let text = trimmed
            .split_once('>')
            .and_then(|(_, body)| body.strip_suffix("</hook_prompt>"))
            .unwrap_or(text);
        fact.push(Event::SystemMessage {
            kind: "hook_prompt".into(),
            text: text.into(),
        });
        return Ok(());
    }

    let context = [
        "<environment_context>",
        "<user_instructions>",
        "<permissions instructions>",
        "<skill>",
        "<user_shell_command>",
        "<turn_aborted>",
        "<recommended_plugins>",
        "<subagent_notification>",
        "<no retained transcript delta entries>",
        "# AGENTS.md",
    ]
    .iter()
    .any(|prefix| trimmed.starts_with(prefix));

    if context {
        fact.push(Event::SystemMessage {
            kind: "context".into(),
            text: text.into(),
        });
    } else if super::claude_meta::ring(text) {
        fact.push(Event::SystemMessage {
            kind: "swarm_ring".into(),
            text: text.into(),
        });
    } else {
        fact.push(Event::UserMessageChunk { text: text.into() });
    }

    Ok(())
}

fn reasoning(
    fact: &mut Fact<'_>,
    payload: &Value,
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    let Some(summary) = payload.get("summary").filter(|value| !value.is_null()) else {
        fact.push(Event::AgentThoughtChunk { text: "".into() });
        return Ok(());
    };

    let Some(parts) = summary.as_array() else {
        fact.push_unknown();
        return Ok(());
    };
    let mut has_unknown = false;
    for raw in parts {
        work.check()?;

        if let Some(text) = object(raw).and_then(|part| part.optional_text("text")) {
            if !text.is_empty() {
                fact.push(Event::AgentThoughtChunk { text });
            }
        } else if !has_unknown {
            fact.push_unknown();
            has_unknown = true;
        }
    }

    if fact.actions.is_empty() {
        fact.push(Event::AgentThoughtChunk { text: "".into() });
    }
    Ok(())
}

pub(super) fn status(item: &Value) -> &'static str {
    if item.text("status") == "interrupted" {
        "interrupted"
    } else if item.boolean("success") == Some(false)
        || matches!(item.text("status").as_str(), "failed" | "declined")
    {
        "failed"
    } else {
        "completed"
    }
}
