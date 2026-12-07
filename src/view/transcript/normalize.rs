//! Provider normalization; file and view policy stay with their owners.

pub(super) mod agy;
mod claude;
mod claude_meta;
mod claude_tools;
pub(super) mod codex;
mod codex_changes;
mod codex_context;
mod codex_facts;
mod codex_items;
mod codex_questions;
mod codex_tools;
mod groups;
mod native_json;
pub(super) mod pi;
mod pi_text;

use super::event::{
    Answer, Event, Meta, NormalizedEvent, Question, QuestionOption, ToolCall, ToolCallUpdate, Usage,
};
use super::source::{SnapshotError, Work};

fn set_session(events: &mut [NormalizedEvent], session: &str) {
    for meta in events.iter_mut().filter_map(|event| event.meta.as_mut()) {
        meta.session_id.replace_range(.., session);
    }
}

pub(crate) fn claude_line(
    line: &[u8],
    work: &mut dyn Work,
) -> Result<Vec<NormalizedEvent>, SnapshotError> {
    claude::line(line, work)
}
