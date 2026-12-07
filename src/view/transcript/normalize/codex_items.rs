//! Materialized Codex items also occur beside their response-item copies in legacy logs.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::codex_facts::{Fact, status};
use super::native_json::{Fields, object};
use super::{Event, SnapshotError, ToolCallUpdate, Work};
use serde_json::{Value, json};

pub(super) fn append(
    fact: &mut Fact<'_>,
    payload: &Value,
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    let Some(item) = payload.object("item") else {
        fact.push_unknown();
        return Ok(());
    };
    fact.source_kind = format!("item_completed/{}", item.text("type"));

    let start = fact.actions.len();
    let id = item.text("id");
    fact.meta.get_or_insert_default().uuid = id.clone();
    match item.text("type").as_str() {
        "Plan" => {
            let text = item.text("text");
            if text.is_empty() {
                fact.push_ignored("item_completed/Plan");
            } else {
                fact.push(Event::ProposedPlan { text });
            }
        }

        "UserMessage" | "AgentMessage" => {
            let user = item.text("type") == "UserMessage";
            if let Some(parts) = item.array("content") {
                for part in parts {
                    work.check()?;
                    if let Some(part) = object(part) {
                        match part.text("type").as_str() {
                            "text" | "Text" => {
                                if user {
                                    super::codex_facts::user_text(fact, &part.text("text"), work)?;
                                } else {
                                    fact.push(Event::AgentMessageChunk {
                                        text: part.text("text"),
                                    });
                                }
                            }
                            "image" | "local_image" => fact.push(Event::Image {
                                role: "user".into(),
                                media_type: "image".into(),
                                text: Some(part.text("path")),
                            }),
                            _ => fact.push_unknown(),
                        }
                    } else {
                        fact.push_unknown();
                    }
                }
            }
        }

        "Reasoning" => {
            let text = item.strings("summary_text").unwrap_or_default();
            let text = if text.is_empty() {
                item.strings("raw_content").unwrap_or_default()
            } else {
                text
            };

            if text.is_empty() {
                fact.push(Event::AgentThoughtChunk { text: "".into() });
            }
            for text in text {
                fact.push(Event::AgentThoughtChunk { text });
            }
        }

        "CommandExecution" => {
            let Some(command) = item.command("command") else {
                fact.push_unknown();
                return Ok(());
            };
            fact.call(
                &id,
                "exec_command",
                "pending",
                json!({"cmd":command, "cwd":item.text("cwd")}),
            );
            super::codex_facts::explore_mark(fact, item, &id);
            output(fact, item, &id, item.text("aggregated_output"));
        }

        "FunctionCallOutput" => {
            super::codex_tools::output(fact, item, true, "id", work)?;
        }
        "FileChange" => super::codex_changes::append(fact, item, "id", work)?,
        "SubAgentActivity" => super::codex_facts::subagent_activity(fact, item),
        "McpToolCall" | "DynamicToolCall" => {
            let name = item.text("tool");

            fact.call(&id, &name, "pending", item["arguments"].clone());

            let saved = saved_item(fact.raw);
            let content = saved.result.or(saved.content_items).map_or_else(
                || {
                    item.object("error")
                        .map_or_else(|| item.text("error"), |error| error.text("message"))
                },
                |raw| raw.get().into(),
            );
            output(fact, item, &id, content);
        }

        "CollabAgentToolCall" => {
            let name = item.text("tool");
            fact.call(
                &id,
                &name,
                "pending",
                json!({"message":item.text("prompt")}),
            );

            let agent_id = item
                .strings("receiver_thread_ids")
                .unwrap_or_default()
                .into_iter()
                .next();
            let content = saved_item(fact.raw)
                .agents_states
                .map_or_else(String::new, |raw| raw.get().into());
            fact.push(Event::ToolCallUpdate(ToolCallUpdate {
                tool_call_id: id,
                status: (status(item)).into(),
                content,
                agent_thread_id: agent_id,
                ..ToolCallUpdate::default()
            }));
        }

        "WebSearch" => web_search(fact, item, &id)?,
        "Extension" => match item.text("kind").as_str() {
            "clock.sleep" => {
                let duration = item.token("durationMs").or_else(|| {
                    payload
                        .token("completed_at_ms")?
                        .checked_sub(payload.token("started_at_ms")?)
                        .filter(|duration| *duration >= 0)
                });
                if let Some(duration) = duration {
                    let duration = crate::view::duration_label(duration as f64 / 1000.0);
                    fact.push(Event::SystemMessage {
                        kind: "sleep".into(),
                        text: format!("Waited {duration}"),
                    });
                } else {
                    fact.push_unknown();
                }
            }

            "web.search" => web_search(fact, item, &id)?,
            "image_gen.generation" => super::codex_facts::image_generation(fact, item, "id"),
            _ => fact.push_unknown(),
        },
        "EnteredReviewMode" | "ExitedReviewMode" => {
            fact.review_mode(
                item.text("type") == "EnteredReviewMode",
                &item.text("user_facing_hint"),
            );
        }

        "HookPrompt" => {
            let mut text = Vec::new();
            for raw in item.array("fragments").unwrap_or_default() {
                work.check()?;
                if let Some(part) = object(raw) {
                    text.push(part.text("text"));
                }
            }
            fact.push(Event::SystemMessage {
                kind: "hook_prompt".into(),
                text: text.join("\n"),
            });
        }

        "ImageGeneration" => super::codex_facts::image_generation(fact, item, "id"),
        "ImageView" => {
            let text = item
                .optional_text("saved_path")
                .or_else(|| item.optional_text("path"))
                .unwrap_or_default();
            fact.push(Event::Image {
                role: "agent".into(),
                media_type: "image".into(),
                text: Some(text),
            });
        }

        "ContextCompaction" => fact.compaction(),
        _ => fact.push_unknown(),
    }
    if fact.actions.len() == start {
        fact.push_unknown();
    }
    fact.mark_mirrors(start);

    Ok(())
}

fn web_search(fact: &mut Fact<'_>, item: &Value, id: &str) -> Result<(), SnapshotError> {
    let input = item
        .get("action")
        .filter(|input| !input.is_null())
        .cloned()
        .unwrap_or_else(|| json!({"query":item.text("query")}));
    fact.call(id, "web_search", "pending", input);
    output(
        fact,
        item,
        id,
        saved_item(fact.raw)
            .results
            .map_or(String::new(), |raw| raw.get().into()),
    );

    Ok(())
}

fn output(fact: &mut Fact<'_>, item: &Value, id: &str, content: String) {
    fact.push(Event::ToolCallUpdate(ToolCallUpdate {
        tool_call_id: id.into(),
        status: status(item).into(),
        content,
        exit_code: item.integer("exit_code"),
        ..ToolCallUpdate::default()
    }));
}

// These values are visible as source text, not normalized tool arguments.
#[derive(Default, serde::Deserialize)]
struct SavedItem<'a> {
    #[serde(borrow)]
    result: Option<&'a serde_json::value::RawValue>,
    #[serde(borrow)]
    content_items: Option<&'a serde_json::value::RawValue>,
    #[serde(borrow)]
    agents_states: Option<&'a serde_json::value::RawValue>,
    #[serde(borrow)]
    results: Option<&'a serde_json::value::RawValue>,
}

fn saved_item(line: &[u8]) -> SavedItem<'_> {
    #[derive(serde::Deserialize)]
    struct Payload<'a> {
        #[serde(borrow)]
        item: SavedItem<'a>,
    }
    #[derive(serde::Deserialize)]
    struct ItemLine<'a> {
        #[serde(borrow)]
        payload: Payload<'a>,
    }
    serde_json::from_slice::<ItemLine<'_>>(line)
        .map(|line| line.payload.item)
        .unwrap_or_default()
}
