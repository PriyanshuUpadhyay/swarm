//! Log records and their bounded previews.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::super::{DiffPreview, PREVIEW_TAIL_LINES, last_lines, tool};
use super::event::{Event, NormalizedEvent};
use super::{ShellRun, TextPreview, command_output_text, record_text, shell_run, strip_terminal};

#[derive(Clone, Debug, PartialEq)]
pub struct Record {
    pub source_id: String,
    pub event: NormalizedEvent,
    pub(super) prior_model: Option<String>,
    pub text_preview: Option<TextPreview>,
    pub diff_preview: Option<DiffPreview>,
    pub output_exit_code: Option<i64>,
    pub output_failed: bool,
    pub shell: Option<ShellRun>,
    pub command_output: Option<TextPreview>,
}

impl Record {
    /// Drops full tool text after preview and failure extraction. The log owns the full copy.
    pub fn new(event: NormalizedEvent, source_id: String, is_codex: bool) -> Self {
        let mut record = Self {
            source_id,
            event,
            prior_model: None,
            text_preview: None,
            diff_preview: None,
            output_exit_code: None,
            output_failed: false,
            shell: None,
            command_output: None,
        };
        let id = || format!("{}:output", record.source_id);
        let preview = |text: &str| {
            let mut preview = TextPreview::new(text, 120);
            preview.id = id();
            preview
        };
        if let Event::ToolCallUpdate(update) = &mut record.event.event {
            let text = strip_terminal(&update.content);
            record.output_exit_code = update
                .exit_code
                .filter(|code| *code != 0)
                .or_else(|| tool::exit_code(Some(&text), Some(""), is_codex));
            record.output_failed = tool::reports_failure(Some(&text), Some(""), is_codex);
            let mut preview = preview(&text);
            if preview.is_truncated {
                preview.tail = last_lines(&text, PREVIEW_TAIL_LINES);
            }
            update.content.clone_from(&preview.text);
            record.text_preview = Some(preview);
        } else if let Event::SystemMessage { kind, text } = &mut record.event.event {
            if kind == "shell_output" {
                record.shell = Some(shell_run(None, text, id()));
            } else if kind == "command_output" {
                record.command_output = Some(preview(&command_output_text(text)));
            }
            let preview = preview(text);
            text.clone_from(&preview.text);
            record.text_preview = Some(preview);
        } else if let Event::ToolDiff(diff) = &mut record.event.event {
            let mut preview = DiffPreview::new(diff);
            preview.id = format!("{}:diff", record.source_id);
            record.diff_preview = Some(preview);
            diff.hunks = Vec::new();
        } else if record.event.event.record_label().is_some() {
            record.text_preview = Some(preview(&record_text(&record.event)));
            if let Event::Ignored { raw, .. } | Event::Unknown { raw } = &mut record.event.event {
                *raw = String::new();
            }
        }
        record
    }
}
