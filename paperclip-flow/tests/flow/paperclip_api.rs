//! A fake Paperclip API on loopback, with the run, issue and tree answers the flow tests use.

use super::*;

#[derive(Debug, PartialEq)]
pub(super) struct Request {
    pub(super) line: String,
    pub(super) body: Value,
}

pub(super) struct Api {
    pub(super) listener: TcpListener,
    pub(super) url: String,
}

impl Api {
    pub(super) fn new() -> Self {
        let (listener, port) = listener();
        let url = format!("http://127.0.0.1:{port}");
        Self { listener, url }
    }

    pub(super) fn serve(&self, count: usize) -> thread::JoinHandle<Vec<Request>> {
        self.serve_with_patch_rejected(count, false)
    }

    pub(super) fn serve_with_patch_rejected(
        &self,
        count: usize,
        reject: bool,
    ) -> thread::JoinHandle<Vec<Request>> {
        self.serve_with(count, reject, |_, _| {})
    }

    pub(super) fn serve_with(
        &self,
        count: usize,
        reject: bool,
        before_response: impl Fn(&str, &mut Value) + Send + 'static,
    ) -> thread::JoinHandle<Vec<Request>> {
        let listener = self.listener.try_clone().unwrap();
        thread::spawn(move || {
            // Long enough for the 11 s claude pick in slow_claude_pick_leaves_the_tree_reads_their_own_time.
            let deadline = Instant::now() + Duration::from_secs(20);
            (0..count)
                .map(|_| {
                    let (mut stream, request) = accept_request(&listener, deadline);
                    serve_request(&mut stream, request, reject, &before_response)
                })
                .collect()
        })
    }
}

pub(super) fn accept_request(listener: &TcpListener, deadline: Instant) -> (TcpStream, Request) {
    let (mut stream, _) = until(deadline, || listener.accept().ok());
    stream.set_nonblocking(false).unwrap();
    let request = read_request(&mut stream);
    (stream, request)
}

pub(super) fn read_request(stream: &mut TcpStream) -> Request {
    stream
        .set_read_timeout(Some(Duration::from_secs(1)))
        .unwrap();

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let mut size = 0;
    loop {
        let mut header = String::new();
        assert_ne!(reader.read_line(&mut header).unwrap(), 0);
        if header == "\r\n" {
            break;
        }
        if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
            size = value.trim().parse().unwrap();
        }
    }

    let mut body = vec![0; size];
    reader.read_exact(&mut body).unwrap();
    let body = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body).unwrap()
    };

    Request {
        line: line.trim_end().into(),
        body,
    }
}

pub(super) const PARENT_RUN: &str = "parent-record";
pub(super) const RETRY_FIRST_RUN: &str = "retry-first-run";
pub(super) const PAST_LIMIT_RUN: &str = "past-tree-limit";
pub(super) const SECOND_RUN: &str = "second-run";
pub(super) const SECOND: &str = "second-child";
pub(super) const TOO_DEEP_RUN: &str = "child-of-child";
pub(super) const FAILED_TREE_READ_RUN: &str = "unreadable-tree-parent";
pub(super) const READ_FAILED_CHILD: &str = "child-of-unreadable-parent";
pub(super) const CHILD: &str = "tree-child";
pub(super) const THIRD: &str = "third-child";
pub(super) const GRANDCHILD: &str = "grandchild";
pub(super) const LEAD: &str = "tree-lead";
pub(super) const COMPANY: &str = "tree-company";

pub(super) fn children_path() -> String {
    format!(
        "/api/companies/{COMPANY}/issues?parentId={LEAD}&sortField=created&sortDir=asc&limit={TREE_LIMIT}"
    )
}

pub(super) fn paperclip_response(path: &str) -> Option<Value> {
    if let Some(run) = path.strip_prefix("/api/heartbeat-runs/") {
        let issue = match run {
            PARENT_RUN | RETRY_FIRST_RUN => CHILD,
            PAST_LIMIT_RUN => THIRD,
            SECOND_RUN => SECOND,
            TOO_DEEP_RUN => GRANDCHILD,
            FAILED_TREE_READ_RUN => READ_FAILED_CHILD,
            _ => return None,
        };
        return Some(json!({"issueId": issue}));
    }

    if let Some(issue_id) = path.strip_prefix("/api/issues/") {
        let parent = match issue_id {
            LEAD => None,
            CHILD | SECOND | THIRD => Some(LEAD),
            GRANDCHILD => Some(CHILD),
            READ_FAILED_CHILD => Some(UNREADABLE_ISSUE),
            _ => return None,
        };
        return Some(json!({
            "id": issue_id, "companyId": COMPANY, "projectId": PROJECT, "parentId": parent
        }));
    }

    if path == children_path() {
        let children = [CHILD, SECOND, THIRD];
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

pub(super) fn serve_request(
    stream: &mut TcpStream,
    request: Request,
    reject_patch: bool,
    before_response: impl FnOnce(&str, &mut Value),
) -> Request {
    let Request { line, body } = &request;
    let descriptor = &body[issue::UNBLOCK_DESCRIPTOR];

    let status = if (reject_patch && line.starts_with("PATCH "))
        || line.contains(&format!("/{RUN_READ_FAILS} "))
        || line.contains(&format!("/{UNREADABLE_ISSUE} "))
    {
        "403 Forbidden"
    } else if line.starts_with("PATCH ")
        && body[issue::STATUS] == issue::BLOCKED
        && (descriptor[issue::OWNER] != unblock_owner()
            || descriptor[issue::ACTION].as_str().is_none_or(str::is_empty))
    {
        "422 Unprocessable Content"
    } else {
        "200 OK"
    };

    let mut response = if line.contains(&format!("/{ISSUE_READ_FAILS} ")) {
        json!({"issueId": UNREADABLE_ISSUE})
    } else if let Some(response) = line
        .strip_prefix("GET ")
        .and_then(|rest| rest.split_whitespace().next())
        .and_then(paperclip_response)
    {
        response
    } else if line.starts_with("GET /api/heartbeat-runs/") {
        json!({"issueId": ISSUE})
    } else if line.starts_with("GET /api/issues/") {
        json!({"id": ISSUE, "projectId": PROJECT, "identifier": "PC-1", "title": "Run task", "parentId": null})
    } else {
        json!({})
    };

    before_response(line, &mut response);
    let response = response.to_string();

    send_response(stream, status, &response);
    request
}

pub(super) fn send_response(stream: &mut TcpStream, status: &str, response: &str) {
    write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}",
        response.len()
    )
    .unwrap();
}
