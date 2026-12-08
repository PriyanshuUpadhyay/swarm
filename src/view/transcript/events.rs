//! Transcript rows for individual events.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::super::tool;
use super::checklist;
use super::event::{Event, ToolCall};
use super::{
    Record, Row, RowKind, SUBAGENT_TOOL, TextPreview, chip, key, peer_text, shell_row, shell_run,
    tagged, task_summary,
};
use super::{RowBody, SystemKind, TurnMark};
use serde_json::Value;
use std::collections::HashMap;

use super::super::ToolState;
use super::{ChildState, PI_CHILD_SLOTS, SubagentChild, SubagentRun};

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
    let agent_type =
        first(&["subagent_type", "agent_type", "role", "Role", "TypeName"]).unwrap_or(name);
    let item = input["items"]
        .as_array()
        .and_then(|items| items.iter().find_map(|item| item["text"].as_str()));
    let description = first(&["description", "message", "prompt", "Prompt", "task"])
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
        let session = event.session_id();
        if let Event::ToolCall(call) = &event.event
            && call.name == SUBAGENT_TOOL
            && !call.tool_call_id.is_empty()
        {
            calls
                .entry((session, call.tool_call_id.as_str()))
                .and_modify(|previous| *previous = None)
                .or_insert(Some(index));
        }
        if let Event::PiChildResults {
            tool_call_id,
            states,
        } = &event.event
            && !tool_call_id.is_empty()
            && let Some(Some(call)) = calls.get(&(session, tool_call_id.as_str()))
        {
            for (state, found) in facts.entry(*call).or_default().iter_mut().zip(states) {
                if found.is_some() && !(*found == Some(ChildState::Started) && state.is_some()) {
                    *state = *found;
                }
            }
        }
    }
    facts
}

pub(in crate::view) fn subagent_run(
    call: &ToolCall,
    state: ToolState,
    result: Option<TextPreview>,
    observed: ChildStates,
) -> SubagentRun {
    let input = &call.input;
    let name = &call.name;
    let call_id = &call.tool_call_id;
    let (agent_type, description) = subagent_labels(input, name);

    let mut run = SubagentRun {
        call_id: call_id.clone(),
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
                call_id.clone()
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
    let mut row = match &record.event.event {
        Event::SubagentActivity {
            agent_thread_id,
            agent_path,
            kind,
        } => {
            let mut row = Row::new(
                RowKind::Subagent,
                format!("Subagent · {agent_path}"),
                key(record, "subagent"),
            );
            let subagent = Some(SubagentRun {
                call_id: agent_thread_id.clone(),
                other_call_ids: Vec::new(),
                children: Vec::new(),
                agent_type: agent_path.clone(),
                description: String::new(),
                state: tool::subagent_state(kind, ToolState::Waiting),
                result: None,
            });
            row.body = RowBody::Subagent { subagent };
            row
        }
        Event::UserMessageChunk { text } => {
            Row::new(RowKind::User, text.clone(), record.event.uuid().into())
        }
        Event::AgentMessageChunk { text } => {
            Row::new(RowKind::Assistant, text.clone(), record.event.uuid().into())
        }
        Event::AgentThoughtChunk { text } | Event::AgentThoughtPart { text } => {
            Row::new(RowKind::Thought, text.clone(), record.event.uuid().into())
        }
        Event::ProposedPlan { text } => {
            Row::new(RowKind::ProposedPlan, text.clone(), key(record, "plan"))
        }
        Event::ToolCall(call) => {
            let ToolCall {
                name,
                input,
                tool_call_id,
                ..
            } = call;
            let id = format!("{tool_call_id}:call");
            if let Some(row) = checklist::tool_row(name, input, id.clone()) {
                return Some(row);
            }
            if is_subagent_call(name) {
                let (agent_type, description) = subagent_labels(input, name);
                let text = if description.is_empty() {
                    agent_type
                } else {
                    format!("{agent_type} · {description}")
                };
                Row::new(RowKind::Subagent, text, id)
            } else {
                let command = tool::command(input, name);
                let path = tool::path(input);
                let title = tool::title(input, command.as_deref(), path.as_deref());
                let text = if title.is_empty() {
                    name.clone()
                } else {
                    format!("{name} · {title}")
                };
                let mut row = Row::new(RowKind::ToolUse, text, id);
                row.detail = Some(input.to_string());
                row
            }
        }
        Event::ToolCallUpdate(update) => Row::new(
            RowBody::ToolResult {
                output: record.text_preview.clone(),
                status: update.status.clone(),
            },
            update.content.clone(),
            format!("{}:result", update.tool_call_id),
        ),
        Event::ToolDiff(diff) => {
            let preview = record.diff_preview.clone()?;
            let mut row = Row::new(
                RowBody::Diff {
                    diff: Some(preview.clone()),
                },
                format!(
                    "{} · +{} −{}",
                    tool::basename(&preview.path),
                    preview.added,
                    preview.removed
                ),
                format!("{}:diff", diff.tool_call_id),
            );
            row.detail = Some(preview.path.clone());
            row
        }
        Event::Elicitation {
            tool_call_id,
            questions,
        } => Row::new(
            RowKind::Question,
            join_lines(questions.iter().map(|entry| entry.question.as_str())),
            format!("{tool_call_id}:ask"),
        ),
        Event::ElicitationResult {
            tool_call_id,
            answers,
        } => Row::new(
            RowKind::Result,
            join_lines(answers.iter().map(|entry| entry.answer.as_str())),
            format!("{tool_call_id}:answer"),
        ),
        Event::PermissionDecision {
            tool_call_id,
            decision,
            ..
        } => Row::new(
            RowKind::Result,
            decision.clone(),
            format!("{tool_call_id}:decision"),
        ),
        Event::Error { message } => Row::new(RowKind::Error, message.clone(), key(record, "error")),
        Event::SystemMessage { kind, text } => system_row(record, kind, text)?,
        Event::SessionInfo { value, .. } if let Some(old) = &record.prior_model => Row::new(
            RowKind::ModelChange,
            format!("{old} → {value}"),
            key(record, "model-change"),
        ),
        Event::SessionInfo { kind, value } if kind != "agent_name" => Row::new(
            RowKind::Notice,
            format!("{kind}: {value}"),
            key(record, "info"),
        ),
        Event::HookResult {
            kind, hook_name, ..
        } => Row::new(
            RowKind::Notice,
            format!("{kind}: {hook_name}"),
            key(record, "hook"),
        ),
        Event::TurnEnded {
            reason,
            duration_ms,
        } => {
            let mut row = Row::new(RowKind::Result, reason.clone(), key(record, "result"));
            row.turn = TurnMark::Ends;
            row.detail = duration_ms.map(|duration| tool::duration_label(duration as f64 / 1000.0));
            row
        }
        Event::Image {
            role,
            media_type,
            text,
        } => Row::new(
            RowKind::Notice,
            text.clone()
                .filter(|text| !text.is_empty())
                .unwrap_or_else(|| format!("{role} image ({media_type})")),
            key(record, "image"),
        ),
        Event::Page | Event::ToolGroup { .. } | Event::PiChildResults { .. } => return None,
        event @ (Event::Ignored { .. }
        | Event::Unknown { .. }
        | Event::Usage(_)
        | Event::QueueOperation { .. }
        | Event::TurnStarted
        | Event::ThreadRolledBack { .. }
        | Event::SessionInfo { .. }) => {
            let (event_type, detail) = event.record_label()?;
            let text = if detail.is_empty() {
                event_type.into()
            } else {
                format!("{event_type} · {detail}")
            };
            let mut row = Row::new(
                RowKind::System,
                text,
                format!("record-{}", record.source_id),
            );
            row.body = RowBody::System {
                system_kind: Some(if matches!(event, Event::Unknown { .. }) {
                    SystemKind::Unmapped
                } else {
                    SystemKind::Record
                }),
                output: record.text_preview.clone(),
                command: None,
            };
            row
        }
    };
    if row.id.is_empty() || row.id.starts_with(':') {
        row.id = format!("event-{}", record.source_id);
    }
    Some(row)
}

fn join_lines<'a>(lines: impl Iterator<Item = &'a str>) -> String {
    lines.collect::<Vec<_>>().join("\n")
}

fn system_row(record: &Record, kind: &str, text: &str) -> Option<Row> {
    Some(match kind {
        "queued_prompt" => {
            let mut row = Row::new(
                RowBody::User {
                    queued_prompt: true,
                },
                text.into(),
                key(record, "queued"),
            );
            row.turn = TurnMark::MidTurn;
            row
        }
        _ if text.trim_start().starts_with("<task-notification>") => {
            let mut row = Row::new(RowKind::Notice, task_summary(text), key(record, "task"));
            row.turn = if kind == "queued_command" {
                TurnMark::MidTurn
            } else {
                TurnMark::Starts
            };
            row
        }
        "peer_message" => {
            let mut row = Row::new(RowKind::Notice, peer_text(text), key(record, "peer"));
            row.turn = TurnMark::Starts;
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
        "shell_output" => shell_row(record.shell.clone()?, key(record, "shell")),
        "interrupted" => {
            let mut row = Row::new(
                RowKind::Notice,
                "Interrupted".into(),
                key(record, "interrupted"),
            );
            row.turn = TurnMark::Ends;
            row
        }
        _ => Row::new(
            RowBody::System {
                system_kind: Some(kind.into()),
                output: record.text_preview.clone(),
                command: (kind == "command").then(|| chip(text)).flatten(),
            },
            text.into(),
            key(
                record,
                if kind == "swarm_ring" {
                    "ring"
                } else {
                    "system"
                },
            ),
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::view::ToolState;
    use crate::view::transcript::reader_rows::ReaderRows;
    use serde_json::json;

    fn rows_of(events: Vec<Value>) -> Vec<Row> {
        let records = events.into_iter().enumerate().map(|(index, event)| {
            Record::new(
                serde_json::from_value(event).unwrap(),
                format!("raw-{index}"),
                false,
            )
        });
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
            let run = rows[0].subagent().expect(name);
            assert_eq!(rows[0].kind(), RowKind::Subagent);
            assert_eq!(rows[0].tool(), None);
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
