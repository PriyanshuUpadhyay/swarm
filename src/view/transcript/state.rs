//! Usage, queue, and transcript view state.

use super::{Record, Row, RowKind, key, meta, string};
use serde::Serialize;
use serde_json::Value;

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ChatUsage {
    pub context: Option<Value>,
    pub context_timestamp: String,
    pub context_notice: String,
    pub remaining_percent: Option<i64>,
}
#[derive(Clone, Default)]
pub struct UsageState {
    context: Option<Value>,
    model: Option<String>,
    reported: bool,
}
impl UsageState {
    pub fn ingest(&mut self, event: &Value) {
        if let Some(model) = model_fact(event) {
            if self.model.as_ref().is_some_and(|old| old != model) {
                self.context = None;
            }
            self.model = Some(model.into());
            return;
        }

        match (string(event, "type"), string(event, "kind")) {
            ("usage", "context") => {
                self.context = Some(event.clone());
                self.reported = true;
            }
            ("system_message", "compaction") => self.context = None,
            _ => (),
        }
    }
    pub fn has_report(&self) -> bool {
        self.reported
    }
    pub fn value(&self) -> Option<ChatUsage> {
        let context = self.context.as_ref()?;
        let remaining_percent = context["context_tokens"]
            .as_i64()
            .zip(context["context_capacity_tokens"].as_i64())
            .and_then(|(used, capacity)| {
                (capacity > 0).then(|| {
                    ((capacity.saturating_sub(used).max(0) as f64 / capacity as f64) * 100.0)
                        .round() as i64
                })
            });
        Some(ChatUsage {
            context: Some(context.clone()),
            context_timestamp: meta(context, "timestamp").into(),
            context_notice: if context["context_tokens"].is_null() {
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
        let event = &record.event;
        if string(event, "type") != "queue_operation" {
            continue;
        }
        match string(event, "operation") {
            "enqueue" => {
                if let Some(text) = event["content"].as_str() {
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
                    .position(|(_, text)| *text == string(event, "content"))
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
    let text = record.event["content"]
        .as_str()
        .filter(|text| super::queue::is_owner(text))?;
    let mut row = Row::new(RowKind::Queued, text.into(), key(record, "queued"));
    row.source_ids.push(record.source_id.clone());
    Some(row)
}
pub fn clear_boundary(records: &[Record], rows: &mut Vec<Row>, at_log_start: bool) {
    if !at_log_start
        || !records.iter().take(30).any(|record| {
            let event = &record.event;
            (string(event, "type") == "hook_result"
                && string(event, "hook_name") == "SessionStart:clear")
                || (string(event, "type") == "system_message"
                    && string(event, "kind") == "command"
                    && string(event, "text").contains("<command-name>/clear</command-name>"))
        })
    {
        return;
    }
    let first_prose = rows
        .iter()
        .position(|row| matches!(row.kind, RowKind::User | RowKind::Assistant))
        .unwrap_or(rows.len());
    let mut index = 0;
    rows.retain(|row| {
        let before = index < first_prose;
        index += 1;
        !(before
            && row.kind == RowKind::System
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
        .map(|record| meta(&record.event, "timestamp").into());
    rows.insert(0, divider);
}
fn model_value(event: &Value) -> Option<&str> {
    (string(event, "type") == "session_info" && string(event, "kind") == "model")
        .then(|| string(event, "value"))
}

pub fn model_fact(event: &Value) -> Option<&str> {
    model_value(event).filter(|model| !model.trim().is_empty())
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
