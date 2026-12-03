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
    let board = thread::spawn(move || {
        for (path, body) in [
            ("/api/health", ready),
            ("/api/issues/lead", issue),
            (
                "/api/companies/company/issues?parentId=lead&sortField=created&sortDir=asc&limit=100&includeBlockedBy=true&offset=0",
                json!([]),
            ),
        ] {
            serve(&board, path, &body);
        }
    });

    let mut snapshot =
        json!({"runs": [{"issue_id": "lead", "project_id": "project"}], "unavailable": []});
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
    board.join().unwrap();

    cache.refresh_at(state, &snapshot, clock, now + Duration::from_secs(6));
    cache.view(state, &mut snapshot);
    assert_eq!(snapshot["paperclip"]["state"], "down");
    assert_eq!(snapshot["paperclip"]["last_good_read_unix_secs"], 100);
    assert_eq!(snapshot["unavailable"], json!(["paperclip"]));
    let saved = cache.saved.lock().unwrap();
    assert_eq!(saved.trees["lead"]["title"], "Known lead");
    assert_eq!(saved.trees["lead"]["read_unix_secs"], 100);
}

fn serve(listener: &TcpListener, path: &str, reply: &Value) {
    let (mut stream, _) = listener.accept().unwrap();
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
