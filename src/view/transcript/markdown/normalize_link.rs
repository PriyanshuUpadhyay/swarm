//! The application's link gate: HTTP(S) URLs and local `file:///` paths.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

pub(crate) fn validate(value: &str) -> bool {
    let bytes = value.trim_matches(es_space).as_bytes();
    bytes
        .get(..7)
        .is_some_and(|p| p.eq_ignore_ascii_case(b"http://"))
        || bytes.get(..8).is_some_and(|p| {
            p.eq_ignore_ascii_case(b"https://") || p.eq_ignore_ascii_case(b"file:///")
        })
}

/// ECMAScript 2025 WhiteSpace + LineTerminator, with Unicode 16 Zs.
/// U+0085 and U+180E are deliberately absent.
fn es_space(ch: char) -> bool {
    matches!(ch, '\u{9}'..='\u{d}' | ' ' | '\u{a0}' | '\u{1680}'
        | '\u{2000}'..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}'
        | '\u{205f}' | '\u{3000}' | '\u{feff}')
}
