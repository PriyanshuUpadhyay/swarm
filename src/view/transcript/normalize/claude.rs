//! Normalizes all Claude record branches, without expanding unused source trees.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::claude_meta::{event, ignored, meta, ring, text_event, text_kind, unknown};
use super::native_json::{Fields, object};
use super::{Event, Meta, NormalizedEvent, Usage};
use serde_json::Value;
use std::collections::HashSet;

#[derive(Debug, Default)]
pub(crate) struct ReaderContext {
    non_question_tools: HashSet<String>,
}

impl ReaderContext {
    pub(crate) fn line(&mut self, line: &[u8]) -> Vec<NormalizedEvent> {
        let Ok(rec) = serde_json::from_slice::<Value>(line) else {
            return vec![unknown(line, &None)];
        };
        let Some(rec) = object(&rec) else {
            return vec![unknown(line, &None)];
        };
        let meta = meta(rec);
        let kind = rec.text("type");
        let mut events = Vec::new();
        match kind.as_str() {
            "attachment" => events.push(attachment(rec, &meta, line)),
            "ai-title" | "custom-title" => events.push(event(
                &meta,
                Event::SessionInfo {
                    kind: "title".into(),
                    value: rec.text(if kind == "ai-title" {
                        "aiTitle"
                    } else {
                        "customTitle"
                    }),
                },
            )),
            "agent-name" => events.push(event(
                &meta,
                Event::SessionInfo {
                    kind: "agent_name".into(),
                    value: rec.text("agentName"),
                },
            )),
            "system" => events.push(system(rec, &meta, line)),
            "cost-state" => events.push(cost(rec, &meta)),
            "queue-operation" => events.push(event(
                &meta,
                Event::QueueOperation {
                    operation: rec.text("operation"),
                    content: rec.optional_text("content"),
                    reason: rec.optional_text("reason"),
                },
            )),
            "last-prompt"
            | "atis-latch"
            | "mode"
            | "permission-mode"
            | "file-history-snapshot"
            | "file-history-delta"
            | "pr-link"
            | "bridge-session"
            | "frame-link"
            | "history-suppression"
            | "artifact-autoreact-ledger"
            | "artifact-comment-monitor"
            | "continued-in"
            | "worktree-state"
            | "relocated"
            | "api-request"
            | "api-request-blob"
            | "api-request-shape"
            | "tools-used"
            | "session-owner" => events.push(ignored(&kind, line, &meta)),
            "" if ["sid", "from", "to", "ts"]
                .iter()
                .all(|key| rec.get(key).is_some()) =>
            {
                events.push(ignored("session-link", line, &meta))
            }
            "user" | "assistant" => messages(
                rec,
                &meta,
                kind == "user",
                line,
                &mut self.non_question_tools,
                &mut events,
            ),
            _ => events.push(unknown(line, &meta)),
        }
        if events.is_empty() {
            events.push(unknown(line, &meta));
        }
        events
    }
}

fn cost(rec: &Value, meta: &Option<Meta>) -> NormalizedEvent {
    event(
        meta,
        Event::Usage(Usage {
            source: "claude".into(),
            kind: "cost".into(),
            cost_completeness: match rec.boolean("hasUnknownModelCost") {
                Some(true) => "partial",
                Some(false) => "complete",
                None => "unknown",
            }
            .into(),
            cost_usd: rec["totalCostUSD"].as_f64().filter(|cost| *cost >= 0.0),
            ..Usage::default()
        }),
    )
}

fn attachment(rec: &Value, meta: &Option<Meta>, line: &[u8]) -> NormalizedEvent {
    let Some(attachment) = rec.object("attachment") else {
        return unknown(line, meta);
    };
    let kind = attachment.text("type");
    match kind.as_str() {
        "hook_success" | "hook_non_blocking_error" | "hook_blocking_error" | "hook_cancelled" => {
            event(
                meta,
                Event::HookResult {
                    kind,
                    hook_event: attachment.text("hookEvent"),
                    hook_name: attachment.text("hookName"),
                    tool_call_id: attachment.text("toolUseID"),
                    exit_code: attachment.integer("exitCode"),
                },
            )
        }
        "hook_permission_decision" => event(
            meta,
            Event::PermissionDecision {
                hook_event: attachment.text("hookEvent"),
                tool_call_id: attachment.text("toolUseID"),
                decision: attachment.text("decision"),
            },
        ),
        "queued_command" => {
            let human = attachment
                .object("origin")
                .is_some_and(|origin| origin.text("kind") == "human");
            let prompt = attachment.text("prompt");
            event(
                meta,
                Event::SystemMessage {
                    kind: (if ring(&prompt) {
                        "swarm_ring"
                    } else if human {
                        "queued_prompt"
                    } else {
                        &kind
                    })
                    .into(),
                    text: prompt,
                },
            )
        }
        "model" => event(
            meta,
            Event::SessionInfo {
                kind: "model".into(),
                value: attachment
                    .object("identity")
                    .map_or(String::new(), |obj| obj.text("modelId")),
            },
        ),
        "total_tokens_reminder"
        | "hook_additional_context"
        | "sandbox_instructions"
        | "bash_output_audience_note"
        | "batching_reminder_sent"
        | "silent_turn_reminder"
        | "skill_listing"
        | "deferred_tools_delta"
        | "mcp_instructions_delta"
        | "prompt_snapshot"
        | "edited_text_file"
        | "agent_listing_delta"
        | "auto_mode"
        | "date"
        | "session_context"
        | "instructions"
        | "environment"
        | "deferred_tools_record"
        | "command_permissions"
        | "diagnostics"
        | "file"
        | "remote_session_change"
        | "nested_memory"
        | "task_reminder"
        | "compact_file_reference"
        | "invoked_skills"
        | "date_change"
        | "dynamic_skill"
        | "task_status"
        | "plan_mode_exit"
        | "thinking_stripped"
        | "read_truncation_notice"
        | "plan_mode"
        | "credential_org"
        | "thinking_drop"
        | "skill_mention" => ignored(&format!("attachment/{kind}"), line, meta),
        _ => unknown(line, meta),
    }
}

fn system(rec: &Value, meta: &Option<Meta>, line: &[u8]) -> NormalizedEvent {
    let kind = rec.text("subtype");
    match kind.as_str() {
        "turn_duration" => event(
            meta,
            Event::TurnEnded {
                duration_ms: rec.integer("durationMs"),
                reason: "completed".into(),
            },
        ),
        "compact_boundary"
        | "away_summary"
        | "informational"
        | "local_command"
        | "scheduled_task_fire"
        | "stop_hook_summary"
        | "model_refusal_fallback" => {
            let content = rec.text("content");
            let command = if kind == "local_command" {
                text_kind(rec, &content)
            } else {
                ""
            };
            let label = if matches!(command, "command" | "command_output") {
                command
            } else if kind == "compact_boundary" {
                "compaction"
            } else if kind == "model_refusal_fallback" {
                "model_fallback"
            } else {
                &kind
            };
            event(
                meta,
                Event::SystemMessage {
                    kind: label.into(),
                    text: if content.is_empty() {
                        rec.text("summary")
                    } else {
                        content
                    },
                },
            )
        }
        "api_error" => {
            let error = rec.object("error");
            let formatted = error
                .as_ref()
                .map_or(String::new(), |error| error.text("formatted"));
            let mut message = if formatted.is_empty() {
                error
                    .as_ref()
                    .map_or(String::new(), |error| error.text("message"))
            } else {
                formatted
            };
            if let (Some(attempt), Some(max)) =
                (rec.integer("retryAttempt"), rec.integer("maxRetries"))
            {
                message = format!("{message} (retry {attempt} of {max})");
            }
            event(meta, Event::Error { message })
        }
        _ => unknown(line, meta),
    }
}

fn messages(
    rec: &Value,
    meta: &Option<Meta>,
    is_user: bool,
    line: &[u8],
    non_question_tools: &mut HashSet<String>,
    events: &mut Vec<NormalizedEvent>,
) {
    let Some(message) = rec.object("message") else {
        return;
    };
    if !is_user {
        let model = message.text("model");
        if !model.is_empty() && model != "<synthetic>" {
            events.push(event(
                meta,
                Event::SessionInfo {
                    kind: "model".into(),
                    value: model.clone(),
                },
            ));
        }
        if model != "<synthetic>"
            && let Some(tokens) = message.object("usage")
        {
            let input = tokens
                .token("input_tokens")
                .zip(tokens.token("cache_read_input_tokens"))
                .zip(tokens.token("cache_creation_input_tokens"))
                .and_then(|((input, read), write)| input.checked_add(read)?.checked_add(write));
            events.push(event(
                meta,
                Event::Usage(Usage {
                    source: "claude".into(),
                    kind: "context".into(),
                    cost_completeness: "unknown".into(),
                    context_tokens: input,
                    input_tokens: input,
                    output_tokens: tokens.token("output_tokens"),
                    cache_read_tokens: tokens.token("cache_read_input_tokens"),
                    cache_write_tokens: tokens.token("cache_creation_input_tokens"),
                    ..Usage::default()
                }),
            ));
        }
    }
    if is_user && let Some(content) = message.optional_text("content") {
        events.push(text_event(meta, rec, true, &content));
    }
    let Some(content) = message.array("content") else {
        return;
    };
    let mut count = 0;
    for raw in content {
        if object(raw).is_some_and(|block| block.text("type") == "tool_result") {
            count += 1;
        }
    }
    let mut has_unknown = false;
    for raw in content {
        let Some(block) = object(raw) else {
            if !has_unknown {
                events.push(unknown(line, meta));
                has_unknown = true;
            }
            continue;
        };
        let kind = block.text("type");
        match kind.as_str() {
            "text" => events.push(text_event(meta, rec, is_user, &block.text("text"))),
            "image" => events.push(event(
                meta,
                Event::Image {
                    role: (if is_user { "user" } else { "agent" }).into(),
                    media_type: block
                        .object("source")
                        .map_or(String::new(), |source| source.text("media_type")),
                    text: None,
                },
            )),
            "fallback" if !is_user => events.push(event(
                meta,
                Event::SystemMessage {
                    kind: "model_fallback".into(),
                    text: format!(
                        "{} -> {}",
                        block
                            .object("from")
                            .map_or(String::new(), |from| from.text("model")),
                        block
                            .object("to")
                            .map_or(String::new(), |to| to.text("model"))
                    ),
                },
            )),
            "thinking" => {
                let thought = block.text("thinking");
                events.push(event(meta, Event::AgentThoughtChunk { text: thought }));
            }
            "tool_use" if !is_user => {
                super::claude_tools::call(block, meta, non_question_tools, events)
            }
            "tool_result" if is_user => super::claude_tools::result(
                block,
                super::claude_tools::ResultLine {
                    rec,
                    meta,
                    line,
                    result_count: count,
                },
                non_question_tools,
                events,
                &mut has_unknown,
            ),
            _ if !has_unknown => {
                events.push(unknown(line, meta));
                has_unknown = true;
            }
            _ => (),
        }
    }
}
