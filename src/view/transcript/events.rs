//! Transcript rows for individual events.

use super::super::tool;
use super::checklist;
use super::{
    RECORD, Record, Row, RowKind, SUBAGENT_TOOL, TextPreview, UNMAPPED, chip, is_record, key, meta,
    peer_text, record_text, shell_row, shell_run, string, tagged, task_summary,
};
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;

use super::super::ToolState;
use super::{ChildState, PI_CHILD_SLOTS, SubagentChild, SubagentRun};

fn call_row_id(event: &Value) -> String {
    format!("{}:call", string(event, "tool_call_id"))
}

/// A subagent's task text is cut to this many characters.
const LABEL_CHARS: usize = 200;

/// The calls that start a subagent: Claude `Agent` (older `Task`), Codex `spawn_agent`, AGY
/// `invoke_subagent`, and Swarm's Pi `subagent` tool (ADR 0140).
fn is_subagent_call(name: &str) -> bool {
    [
        "agent",
        "task",
        "spawn_agent",
        "invoke_subagent",
        SUBAGENT_TOOL,
    ]
    .iter()
    .any(|known| name.eq_ignore_ascii_case(known))
}

/// The agent's type and its task text, as each CLI names them. The Codex argument names changed
/// between versions, so the text falls back through `message` and the first `items` text.
pub(in crate::view) fn subagent_labels(input: &Value, name: &str) -> (String, String) {
    let first = |keys: &[&str]| {
        keys.iter()
            .find_map(|key| input[*key].as_str().filter(|text| !text.is_empty()))
    };
    let agent_type = first(&["subagent_type", "agent_type", "role"]).unwrap_or(name);
    let item = input["items"]
        .as_array()
        .and_then(|items| items.iter().find_map(|item| item["text"].as_str()));
    let description = first(&["description", "message", "prompt", "task"])
        .or(item)
        .unwrap_or("");
    let line = description.lines().next().unwrap_or("");
    (agent_type.into(), line.chars().take(LABEL_CHARS).collect())
}

type ChildStates = [Option<ChildState>; PI_CHILD_SLOTS];

/// Results after a turn still belong to their unique earlier call in the same Pi log.
pub(in crate::view) fn pi_child_facts(records: &[Record]) -> HashMap<usize, ChildStates> {
    let mut calls = HashMap::new();
    let mut facts: HashMap<usize, ChildStates> = HashMap::new();

    for (index, record) in records.iter().enumerate() {
        let event = &record.event;
        let id = string(event, "tool_call_id");
        if id.is_empty() {
            continue;
        }
        let key = (meta(event, "session_id"), id);

        match string(event, "type") {
            "tool_call" if string(event, "name") == SUBAGENT_TOOL => {
                calls
                    .entry(key)
                    .and_modify(|previous| *previous = None)
                    .or_insert(Some(index));
            }

            "pi_child_results" => {
                if let (Some(Some(call)), Some(states)) =
                    (calls.get(&key), event["states"].as_array())
                {
                    for (state, found) in facts.entry(*call).or_default().iter_mut().zip(states) {
                        let found = found
                            .as_str()
                            .and_then(|_| ChildState::deserialize(found).ok());
                        if found.is_some()
                            && !(found == Some(ChildState::Started) && state.is_some())
                        {
                            *state = found;
                        }
                    }
                }
            }
            _ => (),
        }
    }
    facts
}

pub(in crate::view) fn subagent_run(
    event: &Value,
    state: ToolState,
    result: Option<TextPreview>,
    observed: ChildStates,
) -> SubagentRun {
    let input = &event["input"];
    let name = string(event, "name");
    let call_id = string(event, "tool_call_id");
    let (agent_type, description) = subagent_labels(input, name);

    let mut run = SubagentRun {
        call_id: call_id.into(),
        other_call_ids: Vec::new(),
        children: Vec::new(),
        agent_type,
        description,
        state,
        result,
    };

    if let Some(tasks) = input["tasks"]
        .as_array()
        .filter(|tasks| name == SUBAGENT_TOOL && tasks.len() > 1)
    {
        for (i, task) in tasks.iter().take(PI_CHILD_SLOTS).enumerate() {
            let (_, description) = subagent_labels(task, name);
            let id = if i == 0 {
                call_id.to_owned()
            } else {
                format!("{call_id}.{}", i + 1)
            };
            if i != 0 {
                run.other_call_ids.push(id.clone());
            }
            run.children.push(SubagentChild {
                call_id: id,
                description,
                state: observed[i],
            });
        }
    }
    run
}

pub fn row(record: &Record) -> Option<Row> {
    let event = &record.event;
    let event_type = string(event, "type");
    let text = string(event, "text");
    if event_type == "tool_call"
        && let Some(row) =
            checklist::tool_row(string(event, "name"), &event["input"], call_row_id(event))
    {
        return Some(row);
    }
    let mut row = match event_type {
        "subagent_activity" => {
            let path = string(event, "agent_path");
            let mut row = Row::new(
                RowKind::Subagent,
                format!("Subagent · {path}"),
                key(record, "subagent"),
            );
            row.subagent = Some(super::SubagentRun {
                call_id: string(event, "agent_thread_id").into(),
                other_call_ids: Vec::new(),
                children: Vec::new(),
                agent_type: path.into(),
                description: String::new(),
                state: tool::subagent_state(
                    string(event, "kind"),
                    super::super::ToolState::Waiting,
                ),
                result: None,
            });
            row
        }
        "user_message_chunk"
        | "agent_message_chunk"
        | "agent_thought_chunk"
        | "agent_thought_part" => {
            let kind = match event_type {
                "user_message_chunk" => RowKind::User,
                "agent_message_chunk" => RowKind::Assistant,
                _ => RowKind::Thought,
            };
            Row::new(kind, text.into(), meta(event, "uuid").into())
        }
        "proposed_plan" => Row::new(RowKind::ProposedPlan, text.into(), key(record, "plan")),
        "tool_call" if is_subagent_call(string(event, "name")) => {
            let (agent_type, description) = subagent_labels(&event["input"], string(event, "name"));
            Row::new(
                RowKind::Subagent,
                if description.is_empty() {
                    agent_type
                } else {
                    format!("{agent_type} · {description}")
                },
                format!("{}:call", string(event, "tool_call_id")),
            )
        }
        "tool_call" => {
            let command = tool::command(&event["input"], string(event, "name"));
            let path = tool::path(&event["input"]);
            let title = tool::title(&event["input"], command.as_deref(), path.as_deref());
            let name = string(event, "name");
            let mut row = Row::new(
                RowKind::ToolUse,
                if title.is_empty() {
                    name.into()
                } else {
                    format!("{name} · {title}")
                },
                call_row_id(event),
            );

            row.detail = Some(event["input"].to_string());
            row.tool_status = Some(string(event, "status").into());
            row
        }
        "tool_call_update" => {
            let mut row = Row::new(
                RowKind::ToolResult,
                string(event, "content").into(),
                format!("{}:result", string(event, "tool_call_id")),
            );
            row.output = record.text_preview.clone();
            row.tool_status = Some(string(event, "status").into());
            row
        }
        "tool_diff" => {
            let Some(diff) = record.diff_preview.clone() else {
                return Some(Row::new(
                    RowKind::Notice,
                    event.to_string(),
                    key(record, "unknown"),
                ));
            };
            let mut row = Row::new(
                RowKind::Diff,
                format!(
                    "{} · +{} −{}",
                    tool::basename(&diff.path),
                    diff.added,
                    diff.removed
                ),
                format!("{}:diff", string(event, "tool_call_id")),
            );
            row.detail = Some(diff.path.clone());
            row.diff = Some(diff);
            row
        }
        "elicitation" | "elicitation_result" => {
            let questions = event_type == "elicitation";
            let field = if questions { "questions" } else { "answers" };
            let text_field = if questions { "question" } else { "answer" };
            let text = event[field]
                .as_array()
                .into_iter()
                .flatten()
                .map(|entry| string(entry, text_field))
                .collect::<Vec<_>>()
                .join("\n");
            Row::new(
                if questions {
                    RowKind::Question
                } else {
                    RowKind::Result
                },
                text,
                format!(
                    "{}:{}",
                    string(event, "tool_call_id"),
                    if questions { "ask" } else { "answer" }
                ),
            )
        }
        "permission_decision" => Row::new(
            RowKind::Result,
            string(event, "decision").into(),
            format!("{}:decision", string(event, "tool_call_id")),
        ),
        "error" => Row::new(
            RowKind::Error,
            string(event, "message").into(),
            key(record, "error"),
        ),
        "system_message" => {
            let kind = string(event, "kind");
            match kind {
                "queued_prompt" => {
                    let mut row = Row::new(RowKind::User, text.into(), key(record, "queued"));
                    row.system_kind = Some(kind.into());
                    row.arrives_mid_turn = true;
                    row
                }
                _ if text.trim_start().starts_with("<task-notification>") => {
                    let mut row =
                        Row::new(RowKind::Notice, task_summary(text), key(record, "task"));
                    row.arrives_mid_turn = kind == "queued_command";
                    row.starts_turn = !row.arrives_mid_turn;
                    row
                }
                "peer_message" => {
                    let mut row = Row::new(RowKind::Notice, peer_text(text), key(record, "peer"));
                    row.starts_turn = true;
                    row
                }
                "shell_input" => shell_row(
                    shell_run(
                        tagged(text, "bash-input").map(|command| command.trim().into()),
                        "",
                        format!("{}:output", record.source_id),
                    ),
                    key(record, "shell"),
                ),
                "shell_output" => shell_row(record.shell.clone().unwrap(), key(record, "shell")),
                "interrupted" => {
                    let mut row = Row::new(
                        RowKind::Notice,
                        "Interrupted".into(),
                        key(record, "interrupted"),
                    );
                    row.ends_turn = true;
                    row
                }
                _ => {
                    let mut row = Row::new(
                        RowKind::System,
                        text.into(),
                        key(
                            record,
                            if kind == "swarm_ring" {
                                "ring"
                            } else {
                                "system"
                            },
                        ),
                    );
                    row.system_kind = Some(kind.into());
                    row.output = record.text_preview.clone();
                    if kind == "command" {
                        row.command = chip(text);
                    }
                    row
                }
            }
        }
        _ if is_record(event) => {
            let detail = match event_type {
                "queue_operation" => string(event, "operation"),
                _ => string(event, "kind"),
            };

            let mut row = Row::new(
                RowKind::System,
                [event_type, detail]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · "),
                // Its own id form: a uuid-less queue edit also makes a queued row under `key`.
                format!("record-{}", record.source_id),
            );

            // `ignored` is a decision; `unknown` is a line no parser maps, which the chat counts.
            let kind = if event_type == "unknown" {
                UNMAPPED
            } else {
                RECORD
            };
            row.system_kind = Some(kind.into());

            row.output = record.text_preview.clone();
            row
        }

        "session_info" if let Some(old) = &record.prior_model => Row::new(
            RowKind::ModelChange,
            format!("{old} → {}", string(event, "value")),
            key(record, "model-change"),
        ),
        "session_info" => Row::new(
            RowKind::Notice,
            format!("{}: {}", string(event, "kind"), string(event, "value")),
            key(record, "info"),
        ),
        "hook_result" => Row::new(
            RowKind::Notice,
            format!("{}: {}", string(event, "kind"), string(event, "hook_name")),
            key(record, "hook"),
        ),
        "turn_ended" => {
            let mut row = Row::new(
                RowKind::Result,
                string(event, "reason").into(),
                key(record, "result"),
            );
            row.ends_turn = true;
            row.detail = event["duration_ms"]
                .as_f64()
                .map(|duration| tool::duration_label(duration / 1000.0));
            row
        }
        "image" => Row::new(
            RowKind::Notice,
            if text.is_empty() {
                format!(
                    "{} image ({})",
                    string(event, "role"),
                    string(event, "media_type")
                )
            } else {
                text.into()
            },
            key(record, "image"),
        ),
        // A page marker is the tool's own window bound, not a log record.
        "page" => return None,
        // A group mark joins its tool call in ReaderRows.
        "tool_group" | "pi_child_results" => return None,
        // A new event type shows as its JSON until the view learns it.
        _ => {
            let mut row = Row::new(
                RowKind::System,
                event_type.into(),
                format!("record-{}", record.source_id),
            );
            row.system_kind = Some(UNMAPPED.into());
            let mut preview = TextPreview::new(&record_text(event), 120);
            preview.id = format!("{}:output", record.source_id);
            row.output = Some(preview);
            row
        }
    };
    if row.id.is_empty() || row.id.starts_with(':') {
        row.id = format!("event-{}", record.source_id);
    }
    Some(row)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::ToolState;
    use crate::view::transcript::reader_rows::ReaderRows;
    use serde_json::json;

    fn rows_of(events: Vec<Value>) -> Vec<Row> {
        let records = events
            .into_iter()
            .enumerate()
            .map(|(index, event)| Record::new(event, format!("raw-{index}"), false));
        ReaderRows::from_records(records, false, false).unfolded_rows()
    }

    #[test]
    fn each_cli_subagent_call_is_a_subagent_row_with_its_result() {
        let cases = [
            (
                "Agent",
                json!({"subagent_type": "Explore", "description": "Find the parser", "prompt": "long"}),
                "Explore",
                "Find the parser",
            ),
            (
                "spawn_agent",
                json!({"agent_type": "worker", "message": "Check the tests\nmore"}),
                "worker",
                "Check the tests",
            ),
            (
                "invoke_subagent",
                json!({"description": "Review it"}),
                "invoke_subagent",
                "Review it",
            ),
        ];

        for (name, input, agent_type, description) in cases {
            let rows = rows_of(vec![
                json!({"type": "tool_call", "tool_call_id": "c1", "name": name, "input": input, "status": "pending"}),
                json!({"type": "tool_call_update", "tool_call_id": "c1", "status": "completed", "content": "done: 3 files"}),
            ]);

            assert_eq!(rows.len(), 1, "{name}");
            let run = rows[0].subagent.as_ref().expect(name);
            assert_eq!(rows[0].kind, RowKind::Subagent);
            assert_eq!(rows[0].tool, None);
            assert_eq!(
                (run.agent_type.as_str(), run.description.as_str()),
                (agent_type, description)
            );
            assert_eq!(run.state, ToolState::Finished);
            assert_eq!(run.result.as_ref().unwrap().text, "done: 3 files");
            assert_eq!(run.call_id, "c1");
        }
    }
}
