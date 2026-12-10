//! App Markdown producer over the maintained pinned parser.

mod diff_fence;
mod normalize_link;

pub mod display;

pub(super) fn row_display(row: &super::Row) -> Option<display::Display> {
    use super::{RowBody, SystemKind};
    let tree = match &row.body {
        RowBody::System {
            system_kind: Some(SystemKind::Compaction | SystemKind::CompactSummary),
            ..
        } if row.text.contains('\n') => Some(display::display(&row.text)),
        RowBody::User { .. } | RowBody::Queued => Some(display::display_with_breaks(&row.text)),
        RowBody::Assistant | RowBody::ProposedPlan => Some(display::display(&row.text)),
        _ => None,
    };
    tree.and_then(Result::ok)
}

/// Normalizes CR, CRLF, and NUL so `markdown::to_mdast` byte offsets match the returned text.
pub(crate) fn prelude(source: &str) -> std::borrow::Cow<'_, str> {
    // Each CRLF makes later byte offsets 1 smaller; each NUL adds 2.
    // Later columns on a NUL's line can move too (tabs snap to 4-column stops).
    if source.contains('\r') || source.contains('\0') {
        std::borrow::Cow::Owned(
            source
                .replace("\r\n", "\n")
                .replace('\r', "\n")
                .replace('\0', "\u{fffd}"),
        )
    } else {
        std::borrow::Cow::Borrowed(source)
    }
}

/// Byte range of `code` in `source` when it is a CommonMark fenced code block (0-3 leading spaces
/// followed by `` ` `` or `~`), or `None` for an indented code block.
pub(crate) fn fenced_code_range(
    code: &markdown::mdast::Code,
    source: &str,
) -> Option<std::ops::Range<usize>> {
    let pos = code.position.as_ref()?;
    let slice = source.get(pos.start.offset..pos.end.offset)?;
    let spaces = slice.bytes().take_while(|&b| b == b' ').count();
    (spaces <= 3 && matches!(slice.as_bytes().get(spaces), Some(b'`' | b'~')))
        .then_some(pos.start.offset..pos.end.offset)
}

/// Parse CommonMark with tables, strikethrough and autolinks, raw HTML and images off, HTTP(S) links, and NUL as U+FFFD.
///
/// # Errors
///
/// Returns the parser's original diagnostic if parsing fails.
pub fn parse(source: &str) -> Result<markdown::mdast::Node, markdown::message::Message> {
    let source = prelude(source);
    markdown::to_mdast(
        &source,
        &markdown::ParseOptions {
            constructs: markdown::Constructs {
                gfm_autolink_literal: true,
                gfm_footnote_definition: false,
                gfm_label_start_footnote: false,
                gfm_strikethrough: true,
                gfm_table: true,
                html_flow: false,
                html_text: false,
                label_start_image: false,
                ..markdown::Constructs::default()
            },
            gfm_strikethrough_single_tilde: false,
            validate_link: Some(normalize_link::validate),
            ..markdown::ParseOptions::default()
        },
    )
}
