use super::{DiffPreview, TextPreview};
use super::{fold_rows, queue};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub(super) mod checklist;
pub mod display_comments;
mod display_patch;
pub mod event;
mod events;
pub mod find_matches;
pub mod find_wire;
pub mod image_paths;
pub mod live_shown;
pub mod markdown;
mod normalize;
pub mod patch_wire;
pub mod queue_wire;
pub mod reader_rows;
mod records;
mod row_model;
mod shell;
pub mod source;
pub mod source_follow;
mod state;

pub use checklist::TodoItem;
pub use events::row;
pub(super) use events::{pi_child_facts, subagent_run};
pub(in crate::view) use normalize::agy_user_request;
pub use reader_rows::is_collapsed;
pub use records::Record;
pub use row_model::{Row, RowBody, RowKind, SystemKind, TurnMark};
pub(super) use shell::shell_row;
pub use shell::{clean_shell, command_output_text, shell_output_text, shell_run, strip_terminal};
pub use state::{ChatUsage, UsageState, clear_boundary, model_fact, queued, usage};

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct CommandChip {
    pub name: String,
    pub arguments: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub skill_body: Option<TextPreview>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub output: Option<TextPreview>,
}
const SUBAGENT_TOOL: &str = "subagent";
const PI_CHILD_SLOTS: usize = 4;

/// A subagent call: who it is, what it was asked, how far it got, and what it returned.
/// `call_id` names the child log to the server (ADR 0140).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SubagentRun {
    pub call_id: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub other_call_ids: Vec<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<SubagentChild>,
    pub agent_type: String,
    pub description: String,
    pub state: super::ToolState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<TextPreview>,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ChildState {
    Started,
    Done,
    Failed,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct SubagentChild {
    pub call_id: String,
    pub description: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<ChildState>,
}
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ShellRun {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    pub output: TextPreview,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i64>,
}
/// `Row.system_kind` of a hidden bookkeeping record, such as an `ignored` event.
pub const RECORD: &str = "record";
/// `Row.system_kind` of a record no parser maps; the web counts these rows (ADR 0139).
pub const UNMAPPED: &str = "unmapped";

pub(crate) const CONTEXT_COMPACTED: &str = "Context compacted";

/// The whole record: the source line of an ignored or unknown event, else the event itself.
/// JSON is pretty-printed, so the record reads as lines.
pub fn record_text(event: &event::NormalizedEvent) -> String {
    let raw =
        if let event::Event::Ignored { raw, .. } | event::Event::Unknown { raw } = &event.event {
            raw.as_str()
        } else {
            ""
        };
    if raw.is_empty() {
        return serde_json::to_string_pretty(event).unwrap_or_default();
    }
    serde_json::from_str::<Value>(raw)
        .and_then(|value| serde_json::to_string_pretty(&value))
        .unwrap_or_else(|_| raw.into())
}

pub fn is_active(rows: &[Row]) -> bool {
    active_turn_start(rows).is_some()
}

pub fn active_turn_start(rows: &[Row]) -> Option<&Row> {
    let start = rows.iter().rposition(|row| {
        row.opens_turn() || row.arrives_mid_turn() || row.system_kind() == Some("swarm_ring")
    })?;
    (!rows[start..].iter().any(Row::ends_turn)).then_some(&rows[start])
}
pub fn string<'a>(event: &'a Value, field: &str) -> &'a str {
    event[field].as_str().unwrap_or("")
}
fn key(record: &Record, kind: &str) -> String {
    let uuid = record.event.uuid();
    if uuid.is_empty() {
        format!("event-{}", record.source_id)
    } else {
        format!("{uuid}:{kind}")
    }
}
pub(super) fn chip(text: &str) -> Option<CommandChip> {
    let name = tagged(text, "command-name").unwrap_or("").trim();
    (!name.is_empty()).then(|| CommandChip {
        name: name.into(),
        arguments: tagged(text, "command-args").unwrap_or("").trim().into(),
        skill_body: None,
        output: None,
    })
}
pub fn tagged<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let (_, rest) = text.split_once(&format!("<{tag}>"))?;
    rest.split_once(&format!("</{tag}>")).map(|(body, _)| body)
}
fn task_summary(text: &str) -> String {
    for tag in ["summary", "status"] {
        if let Some(value) = tagged(text, tag)
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            return if tag == "summary" {
                value.into()
            } else {
                format!("Background task {value}")
            };
        }
    }
    "Background task finished".into()
}
fn peer_text(text: &str) -> String {
    let trimmed = text.trim();
    if !trimmed.starts_with('<') {
        return text.into();
    }
    let Some((head, body)) = trimmed[1..].split_once('>') else {
        return text.into();
    };
    let name = head.split_whitespace().next().unwrap_or("");
    body.strip_suffix(&format!("</{name}>"))
        .map(|body| body.trim().into())
        .unwrap_or_else(|| text.into())
}
