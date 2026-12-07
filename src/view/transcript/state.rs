//! Usage, queue, and transcript view state.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::event::{Event, NormalizedEvent};
use super::{Record, Row, RowKind, key};
use serde::Serialize;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ChatUsage {
    pub context: Option<NormalizedEvent>,
    pub context_timestamp: String,
    pub context_notice: String,
    pub remaining_percent: Option<i64>,
}
#[derive(Clone, Default)]
pub struct UsageState {
    context: Option<NormalizedEvent>,
    model: Option<String>,
    reported: bool,
}
impl UsageState {
    pub fn ingest(&mut self, event: &NormalizedEvent) {
        if let Some(model) = model_fact(event) {
            if self.model.as_ref().is_some_and(|old| old != model) {
                self.context = None;
            }
            self.model = Some(model.into());
            return;
        }

        if let Event::Usage(usage) = &event.event
            && usage.kind == "context"
        {
            self.context = Some(event.clone());
            self.reported = true;
        } else if event.event.system_kind() == "compaction" {
            self.context = None;
        }
    }
    pub fn has_report(&self) -> bool {
        self.reported
    }
    pub fn value(&self) -> Option<ChatUsage> {
        let context = self.context.as_ref()?;
        let Event::Usage(usage) = &context.event else {
            return None;
        };
        let remaining_percent = usage
            .context_tokens
            .zip(usage.context_capacity_tokens)
            .and_then(|(used, capacity)| {
                (capacity > 0).then(|| {
                    ((capacity.saturating_sub(used).max(0) as f64 / capacity as f64) * 100.0)
                        .round() as i64
                })
            });
        Some(ChatUsage {
            context: Some(context.clone()),
            context_timestamp: context.timestamp().into(),
            context_notice: if usage.context_tokens.is_none() {
                "Context tokens were not reported.".into()
            } else {
                String::new()
            },
            remaining_percent,
        })
    }
}
pub fn usage(records: &[Record]) -> Option<ChatUsage> {
    let mut state = UsageState::default();
    for record in records {
        state.ingest(&record.event);
    }
    state.value()
}
pub fn queued(records: &[Record]) -> Vec<Row> {
    let mut queue: Vec<(&Record, &str)> = Vec::new();
    for record in records {
        let Some((operation, content)) = record.event.event.queue_op() else {
            continue;
        };
        match operation {
            "enqueue" => {
                if let Some(text) = content {
                    queue.push((record, text));
                }
            }
            "dequeue" => {
                if !queue.is_empty() {
                    queue.remove(0);
                }
            }
            "remove" | "popAll" => {
                if let Some(index) = queue
                    .iter()
                    .position(|(_, text)| *text == content.unwrap_or(""))
                {
                    queue.remove(index);
                }
            }
            _ => (),
        }
    }
    queue
        .into_iter()
        .filter_map(|(record, _)| queued_row(record))
        .collect()
}

pub(super) fn queued_row(record: &Record) -> Option<Row> {
    let (_, text) = record.event.event.queue_op()?;
    let text = text.filter(|text| super::queue::is_owner(text))?;
    let mut row = Row::new(RowKind::Queued, text.into(), key(record, "queued"));
    row.source_ids.push(record.source_id.clone());
    Some(row)
}
pub fn clear_boundary(records: &[Record], rows: &mut Vec<Row>, at_log_start: bool) {
    if !at_log_start
        || !records.iter().take(30).any(|record| {
            matches!(&record.event.event, Event::HookResult { hook_name, .. } if hook_name == "SessionStart:clear")
                || matches!(&record.event.event, Event::SystemMessage { kind, text } if kind == "command" && text.contains("<command-name>/clear</command-name>"))
        })
    {
        return;
    }
    let first_prose = rows
        .iter()
        .position(|row| matches!(row.kind(), RowKind::User | RowKind::Assistant))
        .unwrap_or(rows.len());
    let mut index = 0;
    rows.retain(|row| {
        let before = index < first_prose;
        index += 1;
        !(before
            && row.kind() == RowKind::System
            && (row.text.contains("<command-name>/clear</command-name>")
                || row.text.trim().starts_with("<local-command-caveat>")
                || row.text.trim() == "<local-command-stdout></local-command-stdout>"))
    });
    let mut divider = Row::new(
        RowKind::Divider,
        "Context cleared".into(),
        "context-cleared".into(),
    );
    divider.detail = records
        .first()
        .map(|record| record.event.timestamp().into());
    rows.insert(0, divider);
}
pub fn model_fact(event: &NormalizedEvent) -> Option<&str> {
    let Event::SessionInfo { kind, value } = &event.event else {
        return None;
    };
    (kind == "model" && !value.trim().is_empty()).then_some(value)
}

// Outer None means no edit; Some(None) clears a prior marker that is no longer valid.
pub(super) fn model_edit(record: &Record, current: &mut Option<String>) -> Option<Option<String>> {
    let next = model_fact(&record.event)?;
    let prior = current
        .as_deref()
        .or(record.prior_model.as_deref())
        .filter(|old| *old != next);
    let edit = (prior != record.prior_model.as_deref()).then(|| prior.map(str::to_owned));
    if current.as_deref() != Some(next) {
        *current = Some(next.into());
    }
    edit
}

pub(super) fn track_model(record: &mut Record, current: &mut Option<String>) {
    if let Some(edit) = model_edit(record, current) {
        record.prior_model = edit;
    }
}
