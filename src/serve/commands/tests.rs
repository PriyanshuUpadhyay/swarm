//! Tests for server commands.

use super::*;

#[test]
fn a_menu_read_with_a_note_keeps_the_last_fuller_rows() {
    let full = json!({"commands": [{"name": "compact"}, {"name": "skill:plan"}], "note": null});
    let partial = json!({"commands": [{"name": "compact"}], "note": "pi list unavailable"});
    let kept = keep_fuller_rows(Some(&full), partial.clone());
    assert_eq!(kept["commands"], full["commands"]);
    assert_eq!(kept["note"], "pi list unavailable");
    let now = tokio::time::Instant::now();
    assert_eq!(menu_entry(Ok(partial.clone()), now).0, now + COMMANDS_RETRY);
    assert_eq!(menu_entry(Ok(full.clone()), now).0, now + COMMANDS_FRESH);
    let first = keep_fuller_rows(None, partial.clone());
    assert_eq!(first, partial, "with no earlier list the partial rows stay");
    let fresh = json!({"commands": [{"name": "compact"}], "note": null});
    assert_eq!(
        keep_fuller_rows(Some(&full), fresh.clone()),
        fresh,
        "a full read replaces the rows"
    );
}
