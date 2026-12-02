use super::*;

const PARENT_RUN: &str = "parent-record";
const PAST_LIMIT_RUN: &str = "past-tree-limit";
const TOO_DEEP_RUN: &str = "child-of-child";
const CHILD: &str = "tree-child";
const THIRD: &str = "third-child";
const GRANDCHILD: &str = "grandchild";
const LEAD: &str = "tree-lead";
const COMPANY: &str = "tree-company";

fn children_path() -> String {
    format!("/api/companies/{COMPANY}/issues?parentId={LEAD}&sortField=created&sortDir=asc&limit=2")
}

pub(super) fn paperclip_response(path: &str) -> Option<Value> {
    if let Some(run) = path.strip_prefix("/api/heartbeat-runs/") {
        let issue = match run {
            PARENT_RUN => CHILD,
            PAST_LIMIT_RUN => THIRD,
            TOO_DEEP_RUN => GRANDCHILD,
            _ => return None,
        };
        return Some(json!({"issueId": issue}));
    }
    if let Some(issue_id) = path.strip_prefix("/api/issues/") {
        let parent = match issue_id {
            LEAD => None,
            CHILD | THIRD => Some(LEAD),
            GRANDCHILD => Some(CHILD),
            _ => return None,
        };
        return Some(json!({
            "id": issue_id, "companyId": COMPANY, "projectId": PROJECT, "parentId": parent
        }));
    }
    if path == children_path() {
        let children = [CHILD, "second-child", THIRD];
        return Some(
            children
                .into_iter()
                .take(2)
                .map(|id| json!({"id": id, "parentId": LEAD}))
                .collect(),
        );
    }
    None
}

#[test]
fn wrap_records_parent_issue_id() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(6);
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
fn wrap_refuses_children_past_the_tree_limit_or_depth() {
    for (run_id, issue_id, parent_id, list_children) in [
        (PAST_LIMIT_RUN, THIRD, LEAD, true),
        (TOO_DEEP_RUN, GRANDCHILD, CHILD, false),
    ] {
        let state = State::configured();
        let api = Api::new();
        let requests = api.serve(if list_children { 6 } else { 5 });
        let mut wrapper = Running(
            wrap(&state, &api, run_id, "5")
                .args(shell(&mark_started()))
                .spawn()
                .unwrap(),
        );

        assert_eq!(wrapper.wait().code(), Some(1));
        assert!(!state.path().join(STARTED).exists());
        let run = settled_run(&state, run_id);
        assert_eq!(run["settled"]["outcome"], "not_started");
        assert_eq!(run["settled"]["paperclip_status"], "blocked");
        assert!(run["cmd_started_unix_secs"].is_null());
        let entries = needs::list(state.path()).unwrap();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0]["id"], format!("{run_id}:tree_limit"));

        let requests = requests.join().unwrap();
        assert_eq!(
            requests[2].line,
            format!("GET /api/issues/{parent_id} HTTP/1.1")
        );
        if list_children {
            assert_eq!(
                requests[3].line,
                format!("GET {} HTTP/1.1", children_path())
            );
        }
        let [.., patch, comment] = requests.as_slice() else {
            unreachable!();
        };
        assert_eq!(patch.line, format!("PATCH /api/issues/{issue_id} HTTP/1.1"));
        assert_eq!(patch.body["status"], "blocked");
        assert_eq!(
            comment.line,
            format!("POST /api/issues/{issue_id}/comments HTTP/1.1")
        );
        assert_eq!(comment.body["body"], run["settled"]["cause"]);
    }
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
