use super::*;

pub(super) const PARENT_RUN: &str = "parent-record";
pub(super) const CHILD: &str = "tree-child";
pub(super) const LEAD: &str = "tree-lead";

#[test]
fn wrap_records_parent_issue_id() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = Running(
        wrap(&state, &api, PARENT_RUN, "5")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );

    assert!(wrapper.wait().success());
    requests.join().unwrap();
    assert_eq!(settled_run(&state, PARENT_RUN)["parent_issue_id"], LEAD);
}

#[test]
fn wrap_refuses_missing_tree_limit() {
    let state = State::configured();
    let path = state.path().join("config.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    config.as_object_mut().unwrap().remove("tree_task_limit");
    fs::write(path, config.to_string()).unwrap();

    let api = Api::new();
    let requests = api.serve(2);
    let mut wrapper = Running(
        wrap(&state, &api, "missing-tree-limit", "5")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );
    requests.join().unwrap();
    drop(api);

    assert_eq!(wrapper.wait().code(), Some(1));
    assert!(!state.path().join(STARTED).exists());
    let run = settled_run(&state, "missing-tree-limit");
    assert_eq!(run["settled"]["outcome"], "not_started");
    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries[0]["kind"], "no_project");
    assert!(
        entries[0]["cause"]
            .as_str()
            .unwrap()
            .contains("tree_task_limit")
    );
}
