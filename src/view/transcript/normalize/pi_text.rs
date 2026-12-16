//! Pi text blocks, images, and literal skill expansion.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::Event;
use super::native_json::{Fields, object};
use super::pi::Fact;
use crate::view::transcript::event::Handoff;
use serde_json::Value;

pub(super) fn join_text(fact: &mut Fact, content: Option<&Value>) -> String {
    let Some(content) = content else {
        return String::new();
    };
    if let Some(text) = content.as_str() {
        return text.into();
    }
    let Some(blocks) = content.as_array() else {
        fact.incomplete_content();
        return String::new();
    };

    let mut parts = Vec::new();
    for block in blocks {
        match block["type"].as_str() {
            Some("text") => parts.push(block["text"].as_str().unwrap_or_else(|| {
                fact.incomplete_content();
                ""
            })),
            Some("image") => {}
            _ => fact.incomplete_content(),
        }
    }
    parts.join("\n")
}

pub(super) fn append_images(fact: &mut Fact, content: Option<&Value>, role: &str) {
    for raw in content.and_then(Value::as_array).into_iter().flatten() {
        if let Some(block) = object(raw)
            && block.text("type") == "image"
        {
            fact.push(Event::Image {
                role: role.into(),
                media_type: block.text("mimeType"),
                text: None,
            });
        }
    }
}

pub(super) fn append_skill(fact: &mut Fact, text: &str) -> bool {
    const OPEN: &str = "<skill name=\"";
    const CLOSE: &str = "\n</skill>";
    let Some(start) = text.find(OPEN) else {
        return false;
    };
    let head = &text[start + OPEN.len()..];
    let Some(name_end) = head.find("\" location=\"") else {
        return false;
    };
    if name_end == 0 {
        return false;
    }
    let Some(tag_end) = head.find("\">\n") else {
        return false;
    };

    let rest = &head[tag_end + "\">\n".len()..];
    let Some(mut body_len) = rest.find(CLOSE) else {
        return false;
    };
    let mut next = Some(body_len);
    while let Some(at) = next {
        let tail = &rest[at + CLOSE.len()..];
        if tail.is_empty() || tail.starts_with("\n\n") {
            body_len = at;
            break;
        }
        next = rest[at + 1..].find(CLOSE).map(|next| at + 1 + next);
    }

    let name = &head[..name_end];
    let before = text[..start].trim_matches([' ', '\t', '\r', '\n']);
    let after = rest[body_len + CLOSE.len()..].trim_matches([' ', '\t', '\r', '\n']);
    let words = match (before.is_empty(), after.is_empty()) {
        (false, false) => format!("{before}\n\n{after}"),
        (false, true) => before.to_owned(),
        _ => after.to_owned(),
    };

    let command = format!("/skill:{name}");
    fact.handoff.get_or_insert_with(|| {
        let prompt = if words.is_empty() {
            command.clone()
        } else {
            format!("{command} {words}")
        };
        Handoff::OwnerCommand(prompt.into_boxed_str())
    });
    fact.push(Event::SystemMessage {
        kind: "command".into(),
        text: format!("<command-message>{name}</command-message>\n<command-name>{command}</command-name>\n<command-args>{words}</command-args>"),
    });

    fact.push_with_meta(
        Event::SystemMessage {
            kind: "skill_body".into(),
            text: rest[..body_len].into(),
        },
        fact.child_meta(),
    );
    true
}
