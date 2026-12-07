//! Tests for server workspace setup.

use super::*;

#[test]
fn setup_chunks_keep_utf8_boundaries_and_replace_invalid_bytes() {
    let mut pending = Vec::new();
    assert_eq!(setup_text(&mut pending, &[b'a', 0xf0, 0x9f], false), "a");
    assert_eq!(
        setup_text(&mut pending, &[0x98, 0x80, 0xff, 0xe2], false),
        "😀�"
    );
    assert_eq!(setup_text(&mut pending, &[], true), "�");
    assert!(pending.is_empty());
}
