//! Codex mirror and thought joins, and turn rollback replay.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use crate::view::transcript::{
    CONTEXT_COMPACTED, Record, RowKind,
    event::{Event, NormalizedEvent},
    is_collapsed, row,
};
use std::{
    collections::HashMap,
    mem::{Discriminant, discriminant},
};

pub(crate) fn needs_join(record: &Record) -> bool {
    let event = &record.event;
    event.codex_mirror
        || matches!(
            event.event,
            Event::AgentThoughtPart { .. }
                | Event::ThreadRolledBack { .. }
                | Event::ToolCallUpdate(_)
                | Event::ToolDiff(_)
        )
        || event.event.system_kind() == "compaction"
        || mirror_kind(record)
}

pub(in crate::view::transcript) fn thought_parts(
    records: &[Record],
    scopes: &[usize],
    joined: &std::collections::HashSet<usize>,
) -> HashMap<usize, Vec<usize>> {
    let mut steps = Vec::with_capacity(records.len());
    let mut step = 0;

    let mut thoughts = HashMap::<(usize, usize, &str), Vec<usize>>::new();
    for (index, record) in records.iter().enumerate() {
        if !joined.contains(&index)
            && row(record).is_some_and(|row| row.kind != RowKind::Thought && !is_collapsed(&row))
        {
            step += 1;
        }
        steps.push(step);

        if matches!(record.event.event, Event::AgentThoughtChunk { .. }) && !joined.contains(&index)
        {
            thoughts
                .entry((scopes[index], step, record.event.session_id()))
                .or_default()
                .push(index);
        }
    }

    let mut parts = HashMap::<usize, Vec<usize>>::new();
    for (index, record) in records.iter().enumerate() {
        if !matches!(record.event.event, Event::AgentThoughtPart { .. }) {
            continue;
        }
        let entries = thoughts
            .entry((scopes[index], steps[index], record.event.session_id()))
            .or_default();

        let target = entries
            .iter()
            .rev()
            .find(|&&other| other < index)
            .or_else(|| entries.first())
            .copied();
        if let Some(target) = target {
            parts.entry(target).or_default().push(index);
        } else {
            entries.push(index);
        }
    }
    parts
}

pub(in crate::view::transcript) fn rolled_back(records: &[Record]) -> Vec<Record> {
    let mut turns: Vec<Vec<usize>> = Vec::new();
    let mut current = Vec::new();
    let mut explicit = false;
    let mut visible = false;
    let mut removed = std::collections::HashSet::new();
    for (index, record) in records.iter().enumerate() {
        let event = &record.event;
        let kind = &event.event;
        if let Event::ThreadRolledBack { num_turns } = kind {
            if visible || explicit {
                turns.push(std::mem::take(&mut current));
            }
            current.clear();

            let count = usize::try_from(*num_turns).unwrap_or(usize::MAX);
            let keep = turns.len().saturating_sub(count);
            removed.extend(turns.drain(keep..).flatten());
            visible = false;
            explicit = false;
            continue;
        }

        if matches!(kind, Event::TurnStarted | Event::Page)
            || matches!(kind, Event::UserMessageChunk { .. })
                && !explicit
                && visible
                && !event.codex_mirror
        {
            if visible || explicit {
                turns.push(std::mem::take(&mut current));
            }
            current.clear();
            explicit = matches!(kind, Event::TurnStarted);
            visible = false;
        }
        current.push(index);
        visible |= !matches!(kind, Event::SessionInfo { .. } | Event::TurnEnded { .. })
            && row(record).is_some_and(|row| {
                !is_collapsed(&row) && row.system_kind.as_deref() != Some("system")
            });

        if matches!(kind, Event::TurnEnded { .. }) {
            if visible || explicit {
                turns.push(std::mem::take(&mut current));
            }
            current.clear();
            explicit = false;
            visible = false;
        }
    }

    records
        .iter()
        .enumerate()
        .filter(|(index, _)| !removed.contains(index))
        .map(|(_, record)| record.clone())
        .collect()
}

pub(in crate::view::transcript) fn mirror_parts(
    records: &[Record],
    scopes: &[usize],
) -> HashMap<usize, Vec<usize>> {
    let mut parts = HashMap::<usize, Vec<usize>>::new();
    let mut identities =
        HashMap::<(usize, &str, Discriminant<Event>, &str, &str), Vec<usize>>::new();
    let mut texts = HashMap::<(usize, &str, Discriminant<Event>, &str, &str), Vec<usize>>::new();
    let mut idless_texts =
        HashMap::<(usize, &str, Discriminant<Event>, &str, &str), Vec<usize>>::new();
    for (index, record) in records.iter().enumerate() {
        let event = &record.event;

        if event.codex_mirror || !mirror_kind(record) {
            continue;
        }
        let base = (
            scopes[index],
            event.session_id(),
            discriminant(&event.event),
            mirror_label(&event.event),
        );

        let id = item_id(event);
        if !id.is_empty() {
            identities
                .entry((base.0, base.1, base.2, base.3, id))
                .or_default()
                .push(index);
        }

        let key = (base.0, base.1, base.2, base.3, event.event.text());
        texts.entry(key).or_default().push(index);
        if id.is_empty() {
            idless_texts.entry(key).or_default().push(index);
        }
    }
    // An extension image can have only completion copies, with no response item.
    // Use the first copy as its row when no canonical image has this identity.
    for (index, record) in records.iter().enumerate() {
        let event = &record.event;
        let id = item_id(event);
        if matches!(event.event, Event::Image { .. }) && event.codex_mirror && !id.is_empty() {
            identities
                .entry((
                    scopes[index],
                    event.session_id(),
                    discriminant(&event.event),
                    mirror_label(&event.event),
                    id,
                ))
                .or_insert_with(|| vec![index]);
        }
    }

    for (index, record) in records.iter().enumerate() {
        let event = &record.event;
        if !event.codex_mirror || !mirror_kind(record) {
            continue;
        }
        let base = (
            scopes[index],
            event.session_id(),
            discriminant(&event.event),
            mirror_label(&event.event),
        );

        let id = item_id(event);
        let identity = identities
            .get(&(base.0, base.1, base.2, base.3, id))
            .filter(|_| !id.is_empty());
        let text = if id.is_empty() { &texts } else { &idless_texts };
        let key = (base.0, base.1, base.2, base.3, event.event.text());

        let candidates = identity.or_else(|| {
            if matches!(
                event.event,
                Event::ToolCall(_)
                    | Event::SubagentActivity { .. }
                    | Event::ElicitationResult { .. }
            ) {
                None
            } else {
                text.get(&key)
            }
        });

        let target = candidates
            .and_then(|items| items.iter().min_by_key(|&&other| other.abs_diff(index)))
            .copied()
            .or_else(|| {
                // Codex can give a user message's completion a different ID from its response item.
                let previous = index.checked_sub(1)?;
                (matches!(event.event, Event::UserMessageChunk { .. })
                    && texts.get(&key)?.binary_search(&previous).is_ok())
                .then_some(previous)
            });

        if let Some(target) = target.filter(|&target| target != index) {
            parts.entry(target).or_default().push(index);
        }
    }

    let mut group: Vec<usize> = Vec::new();
    for (index, record) in records.iter().enumerate() {
        let event = &record.event;
        if event.event.system_kind() == "compaction" {
            if group
                .first()
                .is_some_and(|&first| records[first].event.session_id() != event.session_id())
            {
                join_compactions(records, &mut group, &mut parts);
            }
            group.push(index);
        } else if !(matches!(
            event.event,
            Event::Ignored { .. } | Event::Usage(_) | Event::SessionInfo { .. }
        ) || matches!(event.event.system_kind(), "developer" | "context"))
        {
            join_compactions(records, &mut group, &mut parts);
        }
    }
    join_compactions(records, &mut group, &mut parts);

    parts
}

fn join_compactions(
    records: &[Record],
    group: &mut Vec<usize>,
    parts: &mut HashMap<usize, Vec<usize>>,
) {
    let target = group.iter().copied().max_by_key(|&index| {
        let event = &records[index].event;

        let text = event.event.text();
        (
            !text.is_empty() && text != CONTEXT_COMPACTED,
            !text.is_empty(),
            !event.codex_mirror,
        )
    });

    if let Some(target) = target {
        parts
            .entry(target)
            .or_default()
            .extend(group.drain(..).filter(|&index| index != target));
    }
}

fn mirror_kind(record: &Record) -> bool {
    let event = &record.event.event;
    if matches!(event, Event::ToolCall(_) | Event::ElicitationResult { .. }) {
        true
    } else if let Event::SystemMessage { kind, .. } = event {
        kind != "compaction"
    } else if matches!(event, Event::AgentThoughtPart { .. }) {
        false
    } else {
        row(record).is_some_and(|row| {
            matches!(
                row.kind,
                RowKind::User
                    | RowKind::Assistant
                    | RowKind::Thought
                    | RowKind::Subagent
                    | RowKind::ProposedPlan
            ) || row.kind == RowKind::Notice && matches!(event, Event::Image { .. })
        })
    }
}

fn mirror_label(event: &Event) -> &str {
    if let Event::SubagentActivity { kind, .. } = event {
        kind
    } else {
        event.system_kind()
    }
}

fn item_id(event: &NormalizedEvent) -> &str {
    if let Event::ToolCall(call) = &event.event {
        &call.tool_call_id
    } else if let Event::ElicitationResult { tool_call_id, .. } = &event.event {
        tool_call_id
    } else if let Event::SubagentActivity {
        agent_thread_id, ..
    } = &event.event
    {
        agent_thread_id
    } else {
        event.uuid()
    }
}
