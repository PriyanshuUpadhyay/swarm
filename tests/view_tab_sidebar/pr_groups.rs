fn review_snapshot(id: &str, number: u64, fork: bool, default: bool) -> Value {
    json!({
        "path": format!("/repo/wt/{id}"), "detached": true,
        "pr_meta": {
            "repo": "example/project", "pr": number, "headRefName": "main",
            "isCrossRepository": fork, "isDefaultBranch": default,
            "detachedOid": format!("{number:039x}{}", id.len())
        }
    })
}

#[test]
fn snapshots_of_one_fork_pr_group_without_other_forks_or_local_main() {
    let mut snap = snapshot(
        vec![
            session("first", "/repo/wt/first", 91),
            session("next", "/repo/wt/next", 92),
            session("other", "/repo/wt/other", 93),
            session("local", "/repo/wt/main", 94),
        ],
        json!({}),
    );
    snap["projects"][0]["workspaces"].as_array_mut().unwrap().extend([
        review_snapshot("first", 7, true, false),
        review_snapshot("next", 7, true, false),
        review_snapshot("other", 8, true, false),
    ]);

    let result = sections(&snap, &owner(), &ViewState::default(), false);
    let chat = |id: &str| result[0].rows.iter().find(|r| r.id == id).unwrap();
    let parent = chat("chat:first").parent_id.as_ref().unwrap();
    assert_eq!(chat("chat:next").parent_id.as_ref(), Some(parent));
    assert_eq!(chat("chat:next").selection.as_ref().unwrap().workspace, "/repo/wt/next");
    assert!(chat("chat:other").parent_id.is_none());
    assert!(chat("chat:local").parent_id.is_none());
}

#[test]
fn detached_main_groups_with_local_main_only_when_not_the_remote_default() {
    for default in [true, false] {
        let mut snap = snapshot(
            vec![session("review", "/repo/wt/review", 92), session("local", "/repo/wt/main", 94)],
            json!({}),
        );
        snap["projects"][0]["workspaces"].as_array_mut().unwrap()
            .push(review_snapshot("review", 7, false, default));

        let result = sections(&snap, &owner(), &ViewState::default(), false);
        let review = result[0].rows.iter().find(|r| r.id == "chat:review").unwrap();
        assert_eq!(review.parent_id.as_deref(), (!default).then_some("/repo/wt/main"));
    }
}
