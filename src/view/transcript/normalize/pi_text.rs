//! Pi text blocks, images, and literal skill expansion.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::native_json::{Fields, object};
use super::pi::Fact;
use super::{Event, SnapshotError, Work};
use serde_json::Value;

pub(super) fn join_text(
    content: Option<&Value>,
    work: &mut dyn Work,
) -> Result<String, SnapshotError> {
    let Some(content) = content else {
        return Ok(String::new());
    };
    if let Some(text) = content.as_str() {
        return Ok(text.into());
    }
    let mut parts = Vec::new();
    for raw in content.as_array().into_iter().flatten() {
        work.check()?;
        if let Some(block) = object(raw)
            && block.text("type") == "text"
        {
            parts.push(block.text("text"));
        }
    }
    Ok(parts.join("\n"))
}

pub(super) fn append_images(
    fact: &mut Fact,
    content: Option<&Value>,
    role: &str,
    work: &mut dyn Work,
) -> Result<(), SnapshotError> {
    for raw in content.and_then(Value::as_array).into_iter().flatten() {
        work.check()?;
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
    Ok(())
}

pub(super) fn append_skill(
    fact: &mut Fact,
    text: &str,
    work: &mut dyn Work,
) -> Result<bool, SnapshotError> {
    const OPEN: &str = "<skill name=\"";
    const CLOSE: &str = "\n</skill>";
    let Some(start) = text.find(OPEN) else {
        return Ok(false);
    };
    let head = &text[start + OPEN.len()..];
    let Some(name_end) = head.find("\" location=\"") else {
        return Ok(false);
    };
    if name_end == 0 {
        return Ok(false);
    }
    let Some(tag_end) = head.find("\">\n") else {
        return Ok(false);
    };
    let rest = &head[tag_end + "\">\n".len()..];
    let Some(mut body_len) = rest.find(CLOSE) else {
        return Ok(false);
    };
    let mut next = Some(body_len);
    while let Some(at) = next {
        work.check()?;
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
    fact.push(
        Event::SystemMessage { kind: "command".into(), text: format!("<command-message>{name}</command-message>\n<command-name>/skill:{name}</command-name>\n<command-args>{words}</command-args>") },
    );
    fact.push_with_meta(
        Event::SystemMessage {
            kind: "skill_body".into(),
            text: rest[..body_len].into(),
        },
        fact.child_meta(),
    );
    Ok(true)
}
