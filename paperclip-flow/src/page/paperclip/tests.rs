use super::*;
use crate::test_support::TempDir;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::TcpListener,
    thread,
};

#[test]
fn offline_refresh_keeps_the_last_tree_and_its_read_time() {
    let scratch = TempDir::new();
    let state = scratch.path();
    let board = TcpListener::bind("127.0.0.1:0").unwrap();
    fs::write(
        state.join("config.json"),
        json!({
            "project_id": "project", "repo": "example/repo", "base_branch": "main",
            "paperclip_web_url": "http://localhost", "tree_task_limit": 2,
            "paperclip_api_url": format!("http://{}", board.local_addr().unwrap()),
        })
        .to_string(),
    )
    .unwrap();

    let ready = json!({"deploymentMode": "local_trusted"});
    let issue = json!({
        "id": "lead", "parentId": null, "companyId": "company", "projectId": "project",
        "identifier": "PC-1", "title": "Known lead",
    });
    let children: Vec<_> = (0..100).map(|n| child(n, json!([]))).collect();

    let board = thread::spawn(move || {
        for (path, body) in [
            ("/api/health", ready),
            ("/api/issues/lead", issue),
            (
                "/api/companies/company/issues?parentId=lead&sortField=created&sortDir=asc&limit=100&includeBlockedBy=true&offset=0",
                json!(children),
            ),
            (
                "/api/companies/company/issues?parentId=lead&sortField=created&sortDir=asc&limit=100&includeBlockedBy=true&offset=100",
                json!([child(100, json!([{"id": "child-0"}]))]),
            ),
            (
                "/api/issues/lead/documents/flow-lead-result",
                json!({"issueId":"lead","key":"flow-lead-result","body":"Duplicate of PC-2."}),
            ),
        ] {
            serve(&board, path, &body);
        }
    });

    let mut snapshot = json!({"runs": [
        {"issue_id": "grandchild", "parent_issue_id": "child-0", "project_id": "project",
         "state": "not_started", "settled": {"cause": "task is a child of a child"}},
        {"issue_id": "child-0", "parent_issue_id": "lead", "project_id": "project"}
    ], "unavailable": []});
    let clock = Clock {
        now_unix_secs: 100,
        day_start_unix_secs: 0,
    };
    let cache = PaperclipCache::default();
    let now = Instant::now();
    cache.refresh_at(state, &snapshot, clock, now);
    cache.view(state, &mut snapshot);
    assert_eq!(snapshot["paperclip"]["state"], "ok");
    assert_eq!(snapshot["paperclip"]["last_good_read_unix_secs"], 100);
    assert_eq!(snapshot["unavailable"], json!([]));
    let trees = snapshot["trees"].as_array().unwrap();
    assert_eq!(trees.len(), 1);
    assert_eq!(trees[0]["parent_issue_id"], "lead");
    assert_eq!(trees[0]["children"][100]["blocked_by"], json!(["child-0"]));
    board.join().unwrap();

    cache.refresh_at(state, &snapshot, clock, now + Duration::from_secs(6));
    cache.view(state, &mut snapshot);
    assert_eq!(snapshot["paperclip"]["state"], "down");
    assert_eq!(snapshot["paperclip"]["last_good_read_unix_secs"], 100);
    assert_eq!(snapshot["unavailable"], json!(["paperclip"]));
    assert_eq!(snapshot["trees"][0]["title"], "Known lead");
    assert_eq!(snapshot["trees"][0]["read_unix_secs"], 100);
    assert_eq!(
        snapshot["trees"][0]["lead_result"]["reason"],
        "Duplicate of PC-2."
    );
}

#[test]
fn snapshot_marks_a_blocked_lead_incomplete_with_two_children() {
    let state = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/state/tree");
    let clock = Clock {
        now_unix_secs: 1796150325,
        day_start_unix_secs: 1796108400,
    };

    let mut snapshot = super::super::snapshot(&state, clock);
    let tree: Value =
        serde_json::from_slice(&fs::read(state.join("paperclip.json")).unwrap()).unwrap();
    let cache = PaperclipCache::default();
    *cache.saved.lock().unwrap() = Saved {
        scope: settings(&state).ok().flatten(),
        trees: HashMap::from([("tree-lead".into(), tree)]),
        last_good: Some(clock.now_unix_secs),
        ..Saved::default()
    };

    cache.view(&state, &mut snapshot);
    assert_eq!(snapshot["config"]["tree_task_limit"], 12);
    assert_eq!(snapshot["needs"][0]["kind"], "tree_limit");
    let trees = snapshot["trees"].as_array().unwrap();
    assert_eq!(trees.len(), 1);
    let tree = &trees[0];
    assert_eq!(tree["lead_run_id"], "tree-lead-run");
    assert_eq!(
        tree["lead_result"],
        json!({"kind": "incomplete", "tasks": 2, "limit": 12, "reason": null})
    );
    assert_eq!(tree["children"][0]["run_id"], "tree-child-run");
    assert_eq!(tree["children"][1]["blocked_by"], json!(["tree-child"]));
}

fn child(n: usize, blockers: Value) -> Value {
    json!({"id": format!("child-{n}"), "parentId": "lead", "identifier": format!("PC-{}", n + 2),
        "title": "Child task", "status": "todo", "blockedBy": blockers})
}

fn serve(listener: &TcpListener, path: &str, reply: &Value) {
    listener.set_nonblocking(true).unwrap();
    let deadline = Instant::now() + Duration::from_secs(2);
    let (mut stream, _) = loop {
        match listener.accept() {
            Ok(connection) => break connection,
            Err(error)
                if error.kind() == io::ErrorKind::WouldBlock && Instant::now() < deadline =>
            {
                thread::sleep(Duration::from_millis(5));
            }
            result => panic!("expected {path}: {result:?}"),
        }
    };
    stream.set_nonblocking(false).unwrap();

    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    let mut request = String::new();
    let mut reader = BufReader::new(&mut stream);
    reader.read_line(&mut request).unwrap();
    assert_eq!(request.trim_end(), format!("GET {path} HTTP/1.1"));
    loop {
        request.clear();
        assert_ne!(reader.read_line(&mut request).unwrap(), 0);
        if request == "\r\n" {
            break;
        }
        assert!(!request.to_ascii_lowercase().starts_with("authorization:"));
    }

    let body = reply.to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}
