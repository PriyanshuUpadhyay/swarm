use super::*;

const PARENT_RUN: &str = "parent-record";
const PAST_LIMIT_RUN: &str = "past-tree-limit";
const TOO_DEEP_RUN: &str = "child-of-child";
const FAILED_TREE_READ_RUN: &str = "unreadable-tree-parent";
const READ_FAILED_CHILD: &str = "child-of-unreadable-parent";
const CHILD: &str = "tree-child";
const THIRD: &str = "third-child";
const GRANDCHILD: &str = "grandchild";
const LEAD: &str = "tree-lead";
const COMPANY: &str = "tree-company";

fn children_path() -> String {
    format!(
        "/api/companies/{COMPANY}/issues?parentId={LEAD}&sortField=created&sortDir=asc&limit={TREE_LIMIT}"
    )
}

pub(super) fn paperclip_response(path: &str) -> Option<Value> {
    if let Some(run) = path.strip_prefix("/api/heartbeat-runs/") {
        let issue = match run {
            PARENT_RUN => CHILD,
            PAST_LIMIT_RUN => THIRD,
            TOO_DEEP_RUN => GRANDCHILD,
            FAILED_TREE_READ_RUN => READ_FAILED_CHILD,
            _ => return None,
        };
        return Some(json!({"issueId": issue}));
    }

    if let Some(issue_id) = path.strip_prefix("/api/issues/") {
        let parent = match issue_id {
            LEAD => None,
            CHILD | THIRD => Some(LEAD),
            GRANDCHILD => Some(CHILD),
            READ_FAILED_CHILD => Some(UNREADABLE_ISSUE),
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
                .take(TREE_LIMIT)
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
fn wrap_keeps_hidden_children_in_the_tree_limit() {
    let state = State::configured();
    fs::create_dir(runfile::dir(state.path())).unwrap();

    for (run_id, issue_id, active) in [
        ("hidden-run", "hidden-child", false),
        ("visible-run", CHILD, true),
        ("visible-retry", CHILD, false),
    ] {
        let path = runfile::path(state.path(), run_id).unwrap();
        let record = json!({
            "run_id": run_id, "issue_id": issue_id, "parent_issue_id": LEAD,
            "settled": if active { Value::Null } else { json!({"outcome": "not_started"}) },
        });
        let path = if active {
            path
        } else {
            runfile::settled(&path)
        };
        fs::write(path, record.to_string()).unwrap();
    }

    let api = Api::new();
    let requests = api.serve_with(12, false, |line, response| {
        if line.contains(&children_path()) {
            *response = json!([
                {"id": CHILD, "parentId": LEAD},
                {"id": THIRD, "parentId": LEAD}
            ]);
        }
    });

    let mut retry = Running(
        wrap(&state, &api, PARENT_RUN, "5")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );
    assert!(retry.wait().success());
    fs::remove_file(state.path().join(STARTED)).unwrap();

    let mut new_child = Running(
        wrap(&state, &api, PAST_LIMIT_RUN, "5")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );
    assert_eq!(new_child.wait().code(), Some(1));
    assert!(!state.path().join(STARTED).exists());
    assert_eq!(
        settled_run(&state, PAST_LIMIT_RUN)["settled"]["outcome"],
        "not_started"
    );

    requests.join().unwrap();
    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries[0]["id"], format!("{PAST_LIMIT_RUN}:tree_limit"));
}

#[test]
fn wrap_reports_failed_lock_reacquire_after_tree_reads() {
    let state = State::configured();
    let lock = runfile::path(state.path(), PARENT_RUN)
        .unwrap()
        .with_extension("lock");
    let api = Api::new();
    let requests = api.serve_with(6, false, move |line, _| {
        if line.contains(&children_path()) {
            fs::remove_file(&lock).unwrap();
            fs::create_dir(&lock).unwrap();
        }
    });
    let mut wrapper = Running(
        wrap(&state, &api, PARENT_RUN, "5")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );

    assert_eq!(wrapper.wait().code(), Some(1));
    assert!(!state.path().join(STARTED).exists());
    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries[0]["kind"], "failed");
    assert_eq!(
        entries[0]["cause"],
        "command could not start: run file unavailable"
    );

    let requests = requests.join().unwrap();
    assert_eq!(requests[4].body["status"], "blocked");
    assert_eq!(requests[5].body["body"], entries[0]["cause"]);
}

#[test]
fn wrap_refuses_failed_tree_read_without_writing_to_paperclip() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(3);
    let mut wrapper = Running(
        wrap(&state, &api, FAILED_TREE_READ_RUN, "5")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );

    requests.join().unwrap();
    assert_eq!(wrapper.wait().code(), Some(1));
    assert!(!state.path().join(STARTED).exists());
    let run = settled_run(&state, FAILED_TREE_READ_RUN);
    assert_eq!(run["settled"]["outcome"], "not_started");
    assert!(run["settled"]["paperclip_status"].is_null());

    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(
        entries[0]["id"],
        format!("{FAILED_TREE_READ_RUN}:api_failed")
    );
    assert_eq!(
        api.listener.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn wrap_admission_fails_closed() {
    let cases = [
        ("no-project", None, false, Some(ISSUE), "no_project"),
        (
            "missing-tree-limit",
            Some(PROJECT),
            false,
            Some(ISSUE),
            "no_project",
        ),
        (
            "wrong-project",
            Some("other"),
            false,
            Some(ISSUE),
            "no_project",
        ),
        (RUN_READ_FAILS, Some(PROJECT), false, None, "api_failed"),
        (
            ISSUE_READ_FAILS,
            Some(PROJECT),
            false,
            Some(UNREADABLE_ISSUE),
            "api_failed",
        ),
        ("stopped", Some(PROJECT), true, Some(ISSUE), "not_started"),
    ];

    for (run_id, config, stopped, issue_get, kind) in cases {
        let state = State::new();
        if let Some(config) = config {
            state.write_config(config);
        }

        if run_id == "missing-tree-limit" {
            let path = state.path().join("config.json");
            let mut config: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            config.as_object_mut().unwrap().remove("tree_task_limit");
            fs::write(path, config.to_string()).unwrap();
        }
        if stopped {
            fs::write(state.path().join("stopped.json"), "unreadable JSON").unwrap();
        }

        let api = Api::new();
        let read_count = if issue_get.is_some() { 2 } else { 1 };
        let requests = api.serve(read_count + if stopped { 2 } else { 0 });
        let mut wrapper = Running(
            wrap(&state, &api, run_id, "5")
                .env("PAPERCLIP_TASK_ID", "not-the-run-issue")
                .args(shell(&mark_started()))
                .spawn()
                .unwrap(),
        );

        assert_eq!(wrapper.wait().code(), Some(1));
        assert!(!state.path().join(STARTED).exists());

        let requests = requests.join().unwrap();
        assert_eq!(
            requests[0].line,
            format!("GET /api/heartbeat-runs/{run_id} HTTP/1.1")
        );
        if let Some(id) = issue_get {
            assert_eq!(requests[1].line, format!("GET /api/issues/{id} HTTP/1.1"));
        }
        assert_eq!(
            api.listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        if stopped {
            assert_settlement(requests, issue::BLOCKED);
        }

        let run = settled_run(&state, run_id);
        assert_eq!(
            run["settled"]["paperclip_status"],
            if stopped {
                json!("blocked")
            } else {
                Value::Null
            }
        );
        assert_eq!(run["issue_id"], json!(issue_get));
        assert_eq!(
            run["project_id"],
            json!(issue_get.filter(|id| *id == ISSUE).map(|_| PROJECT))
        );

        assert_eq!(run["settled"]["outcome"], "not_started");
        for field in ["pgid", "wrapper_pid", "workspace", "cmd_started_unix_secs"] {
            assert!(run.get(field).unwrap().is_null());
        }

        let entries = needs::list(state.path()).unwrap();
        assert_eq!(entries[0]["kind"], kind);
        if run_id == "missing-tree-limit" {
            assert!(
                entries[0]["cause"]
                    .as_str()
                    .unwrap()
                    .contains("tree_task_limit")
            );
        }
    }
}
