//! A fake Paperclip API on loopback, with the run and issue answers the flow tests use.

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

    /// Answer `count` requests, as they come, on a thread that returns them.
    pub(super) fn serve(&self, count: usize) -> thread::JoinHandle<Vec<Request>> {
        let listener = self.listener.try_clone().unwrap();
        thread::spawn(move || {
            // Only a hang guard: a run that holds its push makes its last request late.
            let deadline = Instant::now() + Duration::from_secs(30);
            (0..count)
                .map(|_| {
                    let (mut stream, request) = accept_request(&listener, deadline);
                    serve_request(&mut stream, request)
                })
                .collect()
        })
    }
}

fn accept_request(listener: &TcpListener, deadline: Instant) -> (TcpStream, Request) {
    let (mut stream, _) = until(deadline, || listener.accept().ok());
    stream.set_nonblocking(false).unwrap();
    let request = read_request(&mut stream);
    (stream, request)
}

fn read_request(stream: &mut TcpStream) -> Request {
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

/// Answer one request as Paperclip would: the run's issue, the issue, and a write. A blocked
/// issue with no unblock owner or action is refused, as Paperclip refuses it.
fn serve_request(stream: &mut TcpStream, request: Request) -> Request {
    let Request { line, body } = &request;
    let descriptor = &body[issue::UNBLOCK_DESCRIPTOR];

    let status = if line.starts_with("PATCH ")
        && body[issue::STATUS] == issue::BLOCKED
        && (descriptor[issue::OWNER] != unblock_owner()
            || descriptor[issue::ACTION].as_str().is_none_or(str::is_empty))
    {
        "422 Unprocessable Content"
    } else {
        "200 OK"
    };

    let response = if line.starts_with("GET /api/heartbeat-runs/") {
        json!({"issueId": ISSUE})
    } else if line.starts_with("GET /api/issues/") {
        json!({"id": ISSUE, "projectId": PROJECT, "identifier": "PC-1", "title": "Run task", "parentId": null})
    } else {
        json!({})
    };

    send_response(stream, status, &response.to_string());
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
