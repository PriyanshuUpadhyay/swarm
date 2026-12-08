//! Store tests for the to-do list (ADR 0183).
use super::*;

fn fresh(name: &str) -> PathBuf {
    crate::paths::scratch(&format!("todo-{name}")).unwrap()
}

#[test]
fn ids_grow_and_a_done_item_keeps_its_id() {
    let root = fresh("ids");
    assert_eq!(
        add(&root, Side::You, "Approve the push", "chair", "2026-12-08"),
        Ok(1)
    );
    assert_eq!(
        add(&root, Side::Agents, "Fix test X", "chair", "2026-12-08"),
        Ok(2)
    );
    done(&root, 2, "test X passes", "reviewer", "2026-12-09").unwrap();
    assert_eq!(
        add(&root, Side::Agents, "Next", "chair", "2026-12-09"),
        Ok(3)
    );

    let items = read(&root).unwrap();
    assert_eq!(items.iter().map(|i| i.id).collect::<Vec<_>>(), [1, 2, 3]);
    let closed = items.iter().find(|i| i.id == 2).unwrap();
    assert!(closed.done);
    assert_eq!(closed.reason.as_deref(), Some("test X passes"));
    assert_eq!(closed.close_by.as_deref(), Some("reviewer"));
    assert_eq!(open_for_you(&root).unwrap().len(), 1);
}

#[test]
fn done_refuses_an_empty_reason_an_unknown_id_and_a_second_close() {
    let root = fresh("done");
    add(&root, Side::You, "Approve", "chair", "2026-12-08").unwrap();
    assert!(
        done(&root, 1, "  ", "chair", "2026-12-08")
            .unwrap_err()
            .contains("give a reason")
    );
    assert_eq!(
        done(&root, 9, "x", "chair", "2026-12-08"),
        Err("no item #9".into())
    );

    done(&root, 1, "approved", "chair", "2026-12-08").unwrap();
    assert_eq!(
        done(&root, 1, "again", "chair", "2026-12-08"),
        Err("#1 is already done".into())
    );
}

#[test]
fn free_text_with_separators_reads_back_the_same() {
    let root = fresh("text");
    add(
        &root,
        Side::You,
        "a — b; closed by c, d: e\nnext",
        "x, y: z",
        "2026-12-08",
    )
    .unwrap();

    done(
        &root,
        1,
        "why — because; closed by: yes",
        "chair",
        "2026-12-08",
    )
    .unwrap();

    let item = &read(&root).unwrap()[0];
    assert_eq!(item.text, "a - b; closed by c, d: e next");
    assert_eq!(item.by, "xyz");
    assert_eq!(name(", ;: "), "unknown");
    assert_eq!(serde_json::to_value(Side::Agents).unwrap(), "agents");
    assert_eq!(clean("a\u{1b}[2J\u{1b}]0;x\u{7}b\tc"), "a[2J]0;xb c");
    assert_eq!(
        item.reason.as_deref(),
        Some("why - because; closed by: yes")
    );
}

#[test]
fn a_damaged_list_is_an_error_and_never_empty() {
    let root = fresh("damaged");
    std::fs::create_dir_all(root.join("tmp")).unwrap();
    for text in [
        "# To do\n\n## For you\n\nhand-written note\n",
        "## For you\n- [ ] #1 x — o, 9223372036854775807-01-01\n",
    ] {
        std::fs::write(file(&root), text).unwrap();
        assert!(
            open_for_you(&root)
                .unwrap_err()
                .contains("is not an item line"),
            "{text}"
        );
    }

    std::fs::remove_file(file(&root)).unwrap();
    std::os::unix::fs::symlink("/etc/hosts", file(&root)).unwrap();
    assert!(read(&root).unwrap_err().contains("not a plain file"));
    assert!(add(&root, Side::You, "x", "chair", "2026-12-08").is_err());
}

#[test]
fn add_refuses_text_that_would_make_the_list_unreadable() {
    let root = fresh("size");
    let long = "a".repeat(MAX_BYTES as usize);
    assert!(
        add(&root, Side::You, &long, "chair", "2026-12-08")
            .unwrap_err()
            .contains("KiB")
    );

    add(&root, Side::You, "short", "chair", "2026-12-08").unwrap();
    assert_eq!(read(&root).unwrap().len(), 1);
}

#[test]
fn done_has_room_when_add_reached_its_cap() {
    let root = fresh("room");
    let near = "a".repeat(ADD_BYTES as usize - 200);
    add(&root, Side::You, &near, "chair", "2026-12-08").unwrap();
    assert!(add(&root, Side::You, &"b".repeat(400), "chair", "2026-12-08").is_err());

    done(&root, 1, &"r".repeat(1000), "chair", "2026-12-08").unwrap();
    assert!(read(&root).unwrap()[0].done);
}

#[test]
fn add_and_done_refuse_a_date_that_is_not_yyyy_mm_dd() {
    let root = fresh("date");
    assert!(
        add(&root, Side::You, "x", "chair", "2026/12/08")
            .unwrap_err()
            .contains("YYYY-MM-DD")
    );

    add(&root, Side::You, "x", "chair", "2026-12-08").unwrap();
    assert!(
        done(&root, 1, "ok", "chair", "08-12-2026")
            .unwrap_err()
            .contains("YYYY-MM-DD")
    );
    assert!(read(&root).is_ok());
}

#[test]
fn a_file_named_tmp_holds_no_list() {
    let root = fresh("tmp-file");
    std::fs::write(root.join("tmp"), "").unwrap();

    assert_eq!(read(&root), Ok(Vec::new()));
    assert!(open_for_you(&root).unwrap().is_empty());
}

#[test]
fn add_refuses_when_a_hand_edit_used_up_the_ids() {
    let root = fresh("ids-max");
    std::fs::create_dir_all(root.join("tmp")).unwrap();
    let line = format!("## For agents\n- [ ] #{MAX_ID} x — o, 2026-12-08\n");
    std::fs::write(file(&root), line).unwrap();

    let refused = add(&root, Side::Agents, "y", "chair", "2026-12-08").unwrap_err();
    assert!(refused.contains("ids are used up"), "{refused}");
    assert_eq!(read(&root).unwrap().len(), 1);

    // A larger id is one that a browser cannot read exactly, so the line does not parse.
    let line = format!("## For agents\n- [ ] #{} x — o, 2026-12-08\n", MAX_ID + 1);
    std::fs::write(file(&root), line).unwrap();
    assert!(read(&root).unwrap_err().contains("is not an item line"));
}

#[test]
fn days_between_counts_whole_days_and_refuses_other_dates() {
    assert_eq!(days_between("2026-11-30", "2026-12-08"), Some(8));
    assert_eq!(days_between("2024-02-28", "2024-03-01"), Some(2));
    assert_eq!(days_between("bad", "2026-12-08"), None);
}
