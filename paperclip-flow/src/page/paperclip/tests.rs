use super::*;
use crate::test_support::TempDir;
use std::{
    fs,
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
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
    let more: Vec<_> = (100..200)
        .map(|n| {
            child(
                n,
                json!([
                    {"id":"external", "identifier":"PC-9", "status":"cancelled"}
                ]),
            )
        })
        .collect();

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
                json!(more),
            ),
            (
                "/api/companies/company/issues?parentId=lead&sortField=created&sortDir=asc&limit=100&includeBlockedBy=true&offset=200",
                json!([child(200, json!([]))]),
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
         "state": "not_started", "cmd_started_unix_secs": null,
         "settled": {"cause": "Paperclip parent issue lookup failed"}},
        {"issue_id": "child-0", "parent_issue_id": "lead", "project_id": "project", "cmd_started_unix_secs": 90}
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
    assert_eq!(trees[0]["children"].as_array().unwrap().len(), 200);
    assert_eq!(trees[0]["truncated"], true);
    assert_eq!(
        trees[0]["children"][100]["blocked_by"],
        json!([
            {"issue_id":"external", "issue_key":"PC-9", "status":"cancelled"}
        ])
    );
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
    assert_eq!(
        tree["children"][1]["blocked_by"][0]["issue_id"],
        "tree-child"
    );
}

#[test]
fn bad_local_setup_does_not_claim_paperclip_refused() {
    let scratch = TempDir::new();
    let state = scratch.path();
    fs::write(state.join("config.json"), "{}").unwrap();
    let clock = Clock {
        now_unix_secs: 100,
        day_start_unix_secs: 0,
    };
    let mut snapshot = super::super::snapshot(state, clock);
    PaperclipCache::default().view(state, &mut snapshot);
    assert_eq!(snapshot["paperclip"]["state"], "misconfigured");
    assert_eq!(
        snapshot["paperclip"]["last_error"],
        "Check the Flow config.json file."
    );
}

#[test]
fn keychain_read_deadline_is_down_but_other_keychain_errors_are_setup_errors() {
    for (kind, state) in [
        (io::ErrorKind::TimedOut, "down"),
        (io::ErrorKind::PermissionDenied, "misconfigured"),
    ] {
        let error = KeychainReadError::wrap(kind.into());
        assert_eq!(health_failure(&error).view().0, state);
    }
}

#[test]
fn health_failure_only_calls_typed_setup_errors_misconfigured() {
    let invalid_data = invalid("invalid Paperclip response line");
    assert_eq!(health_failure(&invalid_data).view().0, "down");

    let Err(error) = Client::new("http://127.0.0.1:1", Some("bad\nkey"), None) else {
        panic!("accepted bad read key");
    };
    assert_eq!(health_failure(&error).view().0, "misconfigured");
}

#[test]
fn health_distinguishes_no_reply_wrong_endpoint_unknown_mode_and_refusal() {
    let scratch = TempDir::new();
    let state = scratch.path();
    let clock = Clock {
        now_unix_secs: 100,
        day_start_unix_secs: 0,
    };

    for (reply, expected, reason) in [
        (None, "down", "Paperclip does not answer"),
        (
            Some((200, "<html>Not Paperclip</html>")),
            "misconfigured",
            "Check the Paperclip deployment mode and read settings.",
        ),
        (
            Some((200, r#"{"deploymentMode":"unknown"}"#)),
            "misconfigured",
            "Check the Paperclip deployment mode and read settings.",
        ),
        (
            Some((403, r#"{"error":"private"}"#)),
            "refused",
            "Paperclip refused the read",
        ),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        fs::write(
            state.join("config.json"),
            json!({"project_id":"project", "repo":"example/repo",
            "base_branch":"main", "paperclip_web_url":"http://localhost", "tree_task_limit":2,
            "paperclip_api_url":format!("http://{}", listener.local_addr().unwrap())})
            .to_string(),
        )
        .unwrap();

        let board = thread::spawn(move || {
            let mut stream = accept(&listener, "/api/health");
            if let Some((status, body)) = reply {
                write!(stream, "HTTP/1.1 {status} Test\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
            }
        });

        let cache = PaperclipCache::default();
        let mut snapshot = super::super::snapshot(state, clock);
        cache.refresh(state, &snapshot, clock);
        cache.view(state, &mut snapshot);
        board.join().unwrap();
        assert_eq!(snapshot["paperclip"]["state"], expected);
        assert_eq!(snapshot["paperclip"]["last_error"], reason);
    }
}

#[test]
fn board_deadline_publishes_trees_that_finished_first() {
    let scratch = TempDir::new();
    let state = scratch.path();
    let board = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", board.local_addr().unwrap());
    fs::write(
        state.join("config.json"),
        json!({"project_id":"project", "repo":"example/repo",
        "base_branch":"main", "paperclip_web_url":"http://localhost", "tree_task_limit":2,
        "paperclip_api_url":url})
        .to_string(),
    )
    .unwrap();

    let clock = Clock {
        now_unix_secs: 120,
        day_start_unix_secs: 0,
    };

    let cache = PaperclipCache::default();
    *cache.saved.lock().unwrap() = Saved {
        scope: settings(state).ok().flatten(),
        trees: HashMap::from([(
            "slow".into(),
            json!({"parent_issue_id":"slow", "title":"Prior slow tree",
            "read_unix_secs":100, "children":[] }),
        )]),
        last_good: Some(100),
        ..Saved::default()
    };
    let mut snapshot = json!({"runs": [{"issue_id":"lead", "project_id":"project", "cmd_started_unix_secs":90},
        {"issue_id":"slow", "project_id":"project", "cmd_started_unix_secs":90}], "unavailable":[]});

    let board = thread::spawn(move || {
        serve(
            &board,
            "/api/health",
            &json!({"deploymentMode":"local_trusted"}),
        );
        serve(
            &board,
            "/api/issues/lead",
            &json!({"id":"lead", "parentId":null,
            "companyId":"company", "projectId":"project", "identifier":"PC-1", "title":"Fresh tree"}),
        );

        for (offset, children) in [(0, json!([child(0, json!([]))])), (1, json!([]))] {
            let path = format!(
                "/api/companies/company/issues?parentId=lead&sortField=created&sortDir=asc&limit=100&includeBlockedBy=true&offset={offset}"
            );
            serve(&board, &path, &children);
        }
        serve(
            &board,
            "/api/issues/lead/documents/flow-lead-result",
            &json!({
            "issueId":"lead", "key":"flow-lead-result", "body":"Fresh result."}),
        );

        let mut stream = accept(&board, "/api/issues/slow");
        stream
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let mut byte = [0];
        assert_eq!(std::io::Read::read(&mut stream, &mut byte).unwrap(), 0);
    });

    cache.refresh(state, &snapshot, clock);
    cache.view(state, &mut snapshot);
    assert_eq!(snapshot["paperclip"]["state"], "down");
    assert_eq!(snapshot["paperclip"]["last_good_read_unix_secs"], 120);
    assert_eq!(snapshot["trees"][0]["title"], "Fresh tree");
    assert_eq!(snapshot["trees"][0]["stale"], false);
    assert_eq!(snapshot["trees"][1]["title"], "Prior slow tree");
    assert_eq!(snapshot["trees"][1]["read_unix_secs"], 100);
    assert_eq!(snapshot["trees"][1]["stale"], true);
    board.join().unwrap();
}

fn child(n: usize, blockers: Value) -> Value {
    json!({"id": format!("child-{n}"), "parentId": "lead", "identifier": format!("PC-{}", n + 2),
        "title": "Child task", "status": "todo", "blockedBy": blockers})
}

fn accept(listener: &TcpListener, path: &str) -> TcpStream {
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

    stream
}

fn serve(listener: &TcpListener, path: &str, reply: &Value) {
    let mut stream = accept(listener, path);
    let body = reply.to_string();
    write!(
        stream,
        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
}
