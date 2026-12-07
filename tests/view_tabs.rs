mod tab_fixture;
use std::collections::BTreeSet;
use swarm::view::{choices::OwnerChoices, tabs::TabStrip};
use tab_fixture::*;

#[test]
fn opening() {
    let original = strip(&["design", "review"]);
    assert_eq!(
        original.opening("fix", Some("design")).open,
        ["design", "fix", "review"]
    );
    assert_eq!(original.opening("design", Some("review")), original);
    assert_eq!(
        original.opening("fix", Some("missing")).open,
        ["design", "review", "fix"]
    );
    assert_eq!(TabStrip::default().opening("design", None).open, ["design"]);
}
#[test]
fn closing_and_pruning() {
    let original = TabStrip {
        open: vec![
            "design".into(),
            "review".into(),
            "fix".into(),
            "design".into(),
        ],
    };
    let closed = original.closing("fix");
    assert_eq!(closed.open, ["design", "review"]);
    assert_eq!(original.pruned(&["fix".into()].into()).open, ["fix"]);
    assert!(original.pruned(&BTreeSet::new()).open.is_empty());
    assert_eq!(closed.closing("absent"), closed);
}
#[test]
fn moving() {
    let original = strip(&["design", "review", "fix"]);
    assert_eq!(
        original.moving("design", 2).open,
        ["review", "fix", "design"]
    );
    assert_eq!(original.moving("fix", 0).open, ["fix", "design", "review"]);
    for (key, index) in [
        ("review", 1),
        ("missing", 0),
        ("design", usize::MAX),
        ("design", 3),
    ] {
        assert_eq!(original.moving(key, index), original);
    }
}
#[test]
fn menu_moves_and_targets() {
    let original = strip(&["pending", "design", "review", "fix", "notes"]);
    let targets = original.step_targets(&["pending".into()].into());
    assert!(!targets.contains_key("pending"));
    assert_eq!(targets["design"], (None, Some("review".into())));
    assert_eq!(
        targets["review"],
        (Some("design".into()), Some("fix".into()))
    );
    assert_eq!(targets["notes"], (Some("fix".into()), None));
    let original = original.closing("pending");
    assert_eq!(
        original.stepping("design", "review").open,
        ["review", "design", "fix", "notes"]
    );
    assert_eq!(original.stepping("design", "fix"), original);
    assert_eq!(original.stepping("missing", "design"), original);
    assert_eq!(original.stepping("design", "missing"), original);
    assert!(
        TabStrip::default()
            .step_targets(&BTreeSet::new())
            .is_empty()
    );
    assert_eq!(
        strip(&["design"]).step_targets(&BTreeSet::new())["design"],
        (None, None)
    );
}
#[test]
fn tab_persistence_and_absent_fields() {
    let owner: OwnerChoices = serde_json::from_value(serde_json::json!({
        "workspaceOrder": {"/repo": ["/repo/wt/main"]},
        "tabs": {"/repo/wt/main": {
            "open": ["review", "design"],
            "groups": [{"id": "planning", "members": ["design"]}]
        }}
    }))
    .unwrap();
    assert_eq!(owner.tabs["/repo/wt/main"], strip(&["review", "design"]));
    assert_eq!(
        serde_json::from_value::<OwnerChoices>(serde_json::to_value(&owner).unwrap()).unwrap(),
        owner
    );
    assert_eq!(
        serde_json::from_str::<TabStrip>("{}").unwrap(),
        TabStrip::default()
    );
}
