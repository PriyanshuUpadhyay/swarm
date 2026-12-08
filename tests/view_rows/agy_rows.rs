use super::*;

#[test]
fn agy_read_checklist_and_subagent_rows() {
    let rows = build(vec![
        call(
            "agy-read",
            "read_file",
            json!({"Path": "/work/agy.rs", "StartLine": 10, "EndLine": 25}),
        ),
        call(
            "agy-steps",
            "update_steps",
            json!({"steps": [{"title": "Audit", "status": "done"}, {"title": "Fix", "status": "in_progress"}]}),
        ),
        call(
            "agy-sub",
            "invoke_subagent",
            json!({"Role": "Codebase Researcher", "Prompt": "Inspect parser"}),
        ),
    ]);
    assert_eq!(
        texts(&rows),
        [
            "read_file · agy.rs · lines 10–25",
            "1 of 2 done",
            "Codebase Researcher · Inspect parser",
        ]
    );
    assert_eq!(rows[1].kind(), RowKind::TodoList);
    assert_eq!(rows[2].kind(), RowKind::Subagent);
}
