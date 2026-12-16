//! Project a retained record slice. Full pages and dirty live chunks use these joins.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::{
    joins::{self, JoinIndex, Kind, is_tool_event, starts_scope},
    *,
};
use crate::view::{TextPreview, ToolActivity, ToolState, tool};
use std::borrow::Cow;
use view::normalize::codex::rows as codex;
use view::{
    RECORD, RowKind, TodoItem, UNMAPPED, checklist, pi_child_facts, row, shell_row, subagent_run,
};

pub(super) fn project(
    records: &[Record],
    has_older: bool,
    is_codex: bool,
    context: Option<(bool, bool)>,
) -> Vec<Row> {
    let (records, _) = replay(records, is_codex);
    assemble(&records, has_older, is_codex, context, true)
}

pub(super) fn recovery(
    records: &[Record],
    has_older: bool,
    is_codex: bool,
) -> Result<Vec<Row>, &'static str> {
    let (records, removed_work) = replay(records, is_codex);
    if removed_work {
        return Err("A Codex rollback hid tool activity. Check its effects before resuming.");
    }

    // Recovery needs each result, not a growing checklist snapshot for every task change.
    Ok(assemble(&records, has_older, is_codex, None, false))
}

fn replay(records: &[Record], is_codex: bool) -> (Cow<'_, [Record]>, bool) {
    if !is_codex
        || !records
            .iter()
            .any(|record| matches!(record.event.event, Event::ThreadRolledBack { .. }))
    {
        return (Cow::Borrowed(records), false);
    }

    let removed = codex::rolled_back(records);
    let removed_work = removed.iter().any(|&index| {
        let event = &records[index].event.event;
        is_tool_event(event)
            || matches!(event, Event::SubagentActivity { .. })
            || matches!(event.system_kind(), "shell_input" | "shell_output")
    });

    let retained = records
        .iter()
        .enumerate()
        .filter(|(index, _)| !removed.contains(index))
        .map(|(_, record)| record.clone())
        .collect();
    (Cow::Owned(retained), removed_work)
}

fn assemble(
    records: &[Record],
    has_older: bool,
    is_codex: bool,
    context: Option<(bool, bool)>,
    expand_tasks: bool,
) -> Vec<Row> {
    let mut scope = 0;
    let mut saw_tool = false;
    let mut scopes = Vec::with_capacity(records.len());
    for record in records {
        let event_type = &record.event.event;
        if starts_scope(event_type, saw_tool) {
            scope += 1;
            saw_tool = false;
        }
        scopes.push(scope);
        if is_tool_event(event_type) {
            saw_tool = true;
        }
        if matches!(event_type, Event::TurnEnded { .. }) {
            scope += 1;
            saw_tool = false;
        }
    }

    let mirror_parts = if is_codex {
        codex::mirror_parts(records, &scopes)
    } else {
        HashMap::new()
    };
    let mirror_joined: HashSet<_> = mirror_parts.values().flatten().copied().collect();
    let mut anchors = JoinIndex::new();
    let mut endings = HashMap::new();
    for (index, record) in records.iter().enumerate() {
        if mirror_joined.contains(&index) {
            continue;
        }
        let event = &record.event;
        if let Some(key) = joins::anchor(event) {
            anchors.insert(scopes[index], key, index, event);
        }
        if let Event::TurnEnded { reason, .. } = &event.event {
            endings.insert(scopes[index], reason.as_str());
        }
    }

    let mut updates = HashMap::<usize, Vec<usize>>::new();
    let mut groups = HashMap::<usize, usize>::new();
    let mut diffs = HashMap::<usize, Vec<usize>>::new();
    let mut attached = HashMap::<usize, Vec<usize>>::new();
    let mut activity = HashMap::<usize, Vec<usize>>::new();
    for (index, record) in records.iter().enumerate() {
        let event = &record.event;
        if let Event::ToolCallUpdate(update) = &event.event
            && let Some(agent_id) = update
                .agent_thread_id
                .as_deref()
                .filter(|id| !id.is_empty())
            && let Some(call) =
                anchors.find(scopes[index], (Kind::Tool, &update.tool_call_id), event)
        {
            anchors.insert(0, (Kind::Agent, agent_id), call, event);
        }
    }
    let mut joined = mirror_joined;
    let thought_parts = if is_codex {
        codex::thought_parts(records, &scopes, &joined)
    } else {
        HashMap::new()
    };
    joined.extend(thought_parts.values().flatten().copied());
    for (index, record) in records.iter().enumerate() {
        if joined.contains(&index) {
            continue;
        }
        let event = &record.event;
        let scope = scopes[index];
        let target = if let Event::SubagentActivity {
            agent_thread_id, ..
        } = &event.event
        {
            anchors.find(0, (Kind::Agent, agent_thread_id), event)
        } else {
            joins::references(event).find_map(|key| anchors.find(scope, key, event))
        }
        .filter(|target| {
            event.event.system_kind() != "shell_output" || !attached.contains_key(target)
        });
        if let Some(target) = target {
            if matches!(event.event, Event::SubagentActivity { .. }) {
                activity.entry(target).or_default().push(index);
            } else if matches!(event.event, Event::ToolCallUpdate(_)) {
                updates.entry(target).or_default().push(index);
            } else if matches!(event.event, Event::ToolDiff(_)) {
                diffs.entry(target).or_default().push(index);
            } else if matches!(event.event, Event::ToolGroup { .. }) {
                groups.insert(target, index);
            } else {
                attached.entry(target).or_default().push(index);
            }
        }
        if target.is_some() {
            joined.insert(index);
        }
    }
    let child_facts = pi_child_facts(records);
    let mut tasks: Vec<(String, TodoItem)> = Vec::new();
    let mut rows: Vec<Row> = Vec::new();
    let mut used = HashSet::new();
    let mut last_source_id = None;
    let mut prompt_expected = context.map_or(!has_older, |value| value.0);
    for (index, record) in records.iter().enumerate() {
        if joined.contains(&index) {
            last_source_id = None;
            continue;
        }
        let event = &record.event;
        if matches!(event.event, Event::TurnStarted | Event::TurnEnded { .. }) {
            prompt_expected = true;
        }
        let Some(mut row) = row(record) else {
            continue;
        };
        for part in thought_parts.get(&index).into_iter().flatten() {
            let text = records[*part].event.event.text();
            if !row.text.is_empty() && !text.is_empty() {
                row.text.push('\n');
            }
            row.text.push_str(text);
        }
        if (matches!(event.event, Event::Image { .. }) && event.event.text().is_empty()
            || matches!(
                event.event,
                Event::AgentThoughtChunk { .. }
                    | Event::UserMessageChunk { .. }
                    | Event::AgentMessageChunk { .. }
            ) && row.text.is_empty())
            && let Some(text) = mirror_parts
                .get(&index)
                .into_iter()
                .flatten()
                .map(|index| records[*index].event.event.text())
                .find(|text| !text.is_empty())
        {
            row.text = text.into();
        }
        let last_update = updates
            .get(&index)
            .and_then(|updates| updates.last())
            .map(|index| &records[*index]);

        let update = last_update.and_then(|record| {
            let Event::ToolCallUpdate(update) = &record.event.event else {
                return None;
            };
            Some(update)
        });
        if expand_tasks
            && let Event::ToolCall(call) = &event.event
            && row.kind() == RowKind::TodoList
            && checklist::is_task_change(&call.name)
        {
            checklist::apply_task(
                &mut tasks,
                &call.name,
                &call.input,
                &call.tool_call_id,
                update.and_then(|update| update.task_id.as_deref()),
            );
            let todo = tasks
                .iter()
                .map(|(_, item)| item.clone())
                .collect::<Vec<_>>();
            row.text = checklist::summary(&todo);
            row.body = RowBody::TodoList { todo };
        }
        if is_codex && (row.kind() == RowKind::User || row.system_kind() == Some("swarm_ring")) {
            if row.kind() == RowKind::User && !prompt_expected {
                row.turn = TurnMark::MidTurn;
            }
            prompt_expected = false;
        }
        if let Event::ToolCall(call) = &event.event
            && !row.kind().is_checklist()
        {
            let final_status = update.map_or(call.status.as_str(), |update| &update.status);
            let state = match final_status {
                "failed" => ToolState::Failed,
                "interrupted" => ToolState::Interrupted,
                "completed" if last_update.is_some() => ToolState::Finished,
                _ => match endings.get(&scopes[index]).copied() {
                    Some("aborted") => ToolState::Interrupted,
                    Some("completed") => ToolState::Unreported,
                    _ => {
                        if final_status == "completed" {
                            ToolState::Finished
                        } else {
                            ToolState::Waiting
                        }
                    }
                },
            };
            let input = call.input.clone();
            let name = call.name.as_str();
            let command = tool::command(&input, name);
            let path = tool::path(&input);
            let state = if is_codex
                && state == ToolState::Finished
                && command.is_some()
                && last_update.is_some_and(|record| record.output_failed)
            {
                ToolState::Failed
            } else {
                state
            };
            if row.kind() == RowKind::Subagent {
                let state =
                    activity
                        .get(&index)
                        .and_then(|items| items.last())
                        .map_or(state, |index| {
                            if let Event::SubagentActivity { kind, .. } =
                                &records[*index].event.event
                            {
                                tool::subagent_state(kind, state)
                            } else {
                                state
                            }
                        });

                row.body = RowBody::Subagent {
                    subagent: Some(subagent_run(
                        call,
                        state,
                        last_update.and_then(|record| record.text_preview.clone()),
                        child_facts.get(&index).copied().unwrap_or_default(),
                    )),
                };
            } else {
                let tool = Some(ToolActivity {
                    name: name.into(),
                    header_title: tool::title(&input, command.as_deref(), path.as_deref()),
                    input,
                    output: last_update.and_then(|record| record.text_preview.clone()),
                    diffs: diffs
                        .get(&index)
                        .into_iter()
                        .flatten()
                        .filter_map(|index| records[*index].diff_preview.clone())
                        .collect(),
                    state,
                    exit_code: if command.is_some() {
                        last_update.and_then(|record| record.output_exit_code)
                    } else {
                        None
                    },
                    command,
                    path,
                    duration_seconds: last_update.and_then(|record| {
                        tool::duration(event.timestamp(), record.event.timestamp())
                    }),
                    // Only a stamp with a zone: a page reads a zone-less one as local time.
                    started_at: Some(event.timestamp())
                        .filter(|stamp| {
                            state == ToolState::Waiting && tool::timestamp(stamp).is_some()
                        })
                        .map(str::to_owned),
                    skill_body: None,
                });
                let (group, group_part) = if let Some(&index) = groups.get(&index)
                    && let Event::ToolGroup { group, .. } = &records[index].event.event
                {
                    (group.clone(), String::new())
                } else {
                    (
                        call.group.clone().unwrap_or_default(),
                        call.group_part.clone().unwrap_or_default(),
                    )
                };
                row.body = RowBody::ToolUse {
                    tool,
                    group,
                    group_part,
                };
            }
        }
        for source in attached.get(&index).into_iter().flatten() {
            let child = &records[*source];
            let event = &child.event;
            let text = event.event.text();
            match event.event.system_kind() {
                "shell_output" => {
                    let Some(mut run) = child.shell.clone() else {
                        continue;
                    };
                    run.command = row.shell().and_then(|run| run.command.clone());
                    row = shell_row(run, row.id);
                }
                "skill_body" | "injected" => {
                    let body = if let RowBody::ToolUse {
                        tool: Some(tool), ..
                    } = &mut row.body
                    {
                        &mut tool.skill_body
                    } else if let RowBody::System {
                        command: Some(command),
                        ..
                    } = &mut row.body
                    {
                        row.turn = TurnMark::Starts;
                        &mut command.skill_body
                    } else {
                        continue;
                    };
                    if let Some(earlier) = body {
                        let combined =
                            TextPreview::new(&(earlier.text.clone() + "\n\n" + text), 120);
                        earlier.text = combined.text;
                        earlier.is_truncated |= combined.is_truncated
                            || child
                                .text_preview
                                .as_ref()
                                .is_some_and(|preview| preview.is_truncated);
                        earlier.full_bytes += 2 + child
                            .text_preview
                            .as_ref()
                            .map_or(text.len(), |preview| preview.full_bytes);
                        earlier.full_lines += 1 + child
                            .text_preview
                            .as_ref()
                            .map_or(1, |preview| preview.full_lines);
                        earlier.hidden_lines = earlier
                            .full_lines
                            .saturating_sub(TextPreview::new(&earlier.text, 120).full_lines);
                    } else {
                        *body = child.text_preview.clone();
                    }
                }
                _ => {
                    if let RowBody::System {
                        command: Some(command),
                        ..
                    } = &mut row.body
                    {
                        command.output = child.command_output.clone();
                    }
                }
            }
        }
        row.anchor_source_id = record.source_id.clone();
        let mut sources = vec![index];
        sources.extend(updates.get(&index).into_iter().flatten());
        sources.extend(groups.get(&index));
        sources.extend(diffs.get(&index).into_iter().flatten());
        sources.extend(attached.get(&index).into_iter().flatten());
        sources.extend(activity.get(&index).into_iter().flatten());
        sources.extend(mirror_parts.get(&index).into_iter().flatten());
        sources.extend(thought_parts.get(&index).into_iter().flatten());
        sources.sort_unstable();
        row.source_ids = sources
            .iter()
            .map(|index| records[*index].source_id.clone())
            .collect();
        if let Some(last) = rows.last_mut()
            && last.kind() == row.kind()
            && last_source_id.as_ref() == Some(&row.id)
            && matches!(
                row.kind(),
                RowKind::User | RowKind::Assistant | RowKind::Thought
            )
        {
            last.text += &row.text;
            last.source_ids.extend(row.source_ids);
            continue;
        }
        last_source_id = Some(row.id.clone());
        if used.contains(&row.id) {
            row.id += &format!("#{}", record.source_id);
        }
        used.insert(row.id.clone());
        rows.push(row);
    }
    let first_boundary = rows.iter().find(|row| row.opens_turn() || row.ends_turn());
    let mut turn_open = context.map_or(
        has_older && first_boundary.is_none_or(|row| row.ends_turn()),
        |value| value.1,
    );
    for row in &mut rows {
        if row.system_kind() == Some("swarm_ring") && !turn_open {
            row.turn = TurnMark::Starts;
        }
        if row.opens_turn() {
            turn_open = true;
        }
        if row.ends_turn() {
            turn_open = false;
        }
        row.collapsed = is_collapsed(row);
    }
    // The CLI shows only its current checklist, so an older one is hidden.
    let current = rows.iter().rposition(|row| row.kind() == RowKind::TodoList);
    for (index, row) in rows.iter_mut().enumerate() {
        if row.kind() == RowKind::TodoList && Some(index) != current {
            row.collapsed = true;
        }
    }
    rows
}

pub fn is_collapsed(row: &Row) -> bool {
    (row.kind() == RowKind::Notice
        && !row.starts_turn()
        && ["hook_success", "title:", "model:", "cwd:"]
            .iter()
            .any(|prefix| row.text.starts_with(prefix)))
        || (row.kind() == RowKind::System
            && (row.text.trim().is_empty()
                // Codex writes its setup prompt and AGENTS.md as developer and context messages.
                || matches!(
                    row.system_kind(),
                    Some("injected" | "developer" | "context" | RECORD | UNMAPPED)
                )))
}
