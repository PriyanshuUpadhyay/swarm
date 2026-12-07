//! Claude metadata and text classification from the provider record.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::native_json::Fields;
use super::{Event, Meta, NormalizedEvent};
use serde_json::Value;

pub(super) fn meta(rec: &Value) -> Option<Meta> {
    Some(Meta {
        session_id: rec.text("sessionId"),
        uuid: rec.text("uuid"),
        timestamp: rec.text("timestamp"),
        parent_uuid: rec.optional_text("parentUuid"),
        source_tool_use_id: rec.optional_text("sourceToolUseID"),
    })
}

pub(super) fn event(meta: &Option<Meta>, event: Event) -> NormalizedEvent {
    NormalizedEvent {
        meta: meta.clone(),
        ..event.into()
    }
}

pub(super) fn unknown(line: &[u8], meta: &Option<Meta>) -> NormalizedEvent {
    event(
        meta,
        Event::Unknown {
            raw: String::from_utf8_lossy(line).into_owned(),
        },
    )
}

pub(super) fn ignored(kind: &str, line: &[u8], meta: &Option<Meta>) -> NormalizedEvent {
    event(
        meta,
        Event::Ignored {
            kind: kind.into(),
            raw: String::from_utf8_lossy(line).into_owned(),
        },
    )
}

pub(super) fn ring(text: &str) -> bool {
    let mut any = false;
    for line in text.split('\n') {
        let line = line.trim_matches([' ', '\t', '\r']);
        if line.is_empty() {
            continue;
        }
        if !line.starts_with("swarm: new message. Run swarm inbox") {
            return false;
        }
        any = true;
    }
    any
}

fn starts(text: &str, prefixes: &[&str]) -> bool {
    prefixes.iter().any(|prefix| text.starts_with(prefix))
}

pub(super) fn text_kind(rec: &Value, text: &str) -> &'static str {
    if rec.boolean("isCompactSummary") == Some(true) {
        return "compact_summary";
    }
    if ring(text) {
        return "swarm_ring";
    }
    let trimmed = text.trim_start_matches([' ', '\t', '\r', '\n']);
    if starts(
        trimmed,
        &["<command-name>", "<command-message>", "<command-args>"],
    ) {
        return "command";
    }
    if starts(
        trimmed,
        &["<local-command-stdout>", "<local-command-stderr>"],
    ) {
        return "command_output";
    }
    if trimmed.starts_with("<task-notification>") {
        return "task_notification";
    }
    if trimmed.starts_with("<bash-input>") {
        return "shell_input";
    }
    if starts(trimmed, &["<bash-stdout>", "<bash-stderr>"]) {
        return "shell_output";
    }
    let is_meta = rec.boolean("isMeta") == Some(true);
    if is_meta && trimmed.starts_with("Base directory for this skill:") {
        return "skill_body";
    }
    if trimmed.starts_with("[Request interrupted by user") {
        return "interrupted";
    }
    if starts(
        trimmed,
        &[
            "<system-reminder>",
            "<fork-boilerplate",
            "<local-command-caveat>",
        ],
    ) {
        return "injected";
    }
    let from_agent = rec
        .object("origin")
        .and_then(|origin| origin.optional_text("kind"))
        .is_some_and(|kind| kind != "human");
    if from_agent || starts(trimmed, &["<teammate-message", "<cross-session-message"]) {
        return "peer_message";
    }
    if is_meta {
        return "injected";
    }
    ""
}

pub(super) fn text_event(
    meta: &Option<Meta>,
    rec: &Value,
    is_user: bool,
    text: &str,
) -> NormalizedEvent {
    if is_user {
        let kind = text_kind(rec, text);
        if !kind.is_empty() {
            return event(
                meta,
                Event::SystemMessage {
                    kind: kind.into(),
                    text: text.into(),
                },
            );
        }
    }
    let text = text.into();
    event(
        meta,
        if is_user {
            Event::UserMessageChunk { text }
        } else {
            Event::AgentMessageChunk { text }
        },
    )
}
