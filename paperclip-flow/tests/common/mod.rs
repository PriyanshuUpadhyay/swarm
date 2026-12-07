use std::{
    fs,
    io::{self, BufRead, Write},
    path::{Path, PathBuf},
    process::Child,
    sync::atomic::{AtomicUsize, Ordering},
};

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new() -> Self {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "pcflow-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&path).unwrap();
        Self(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// The `config.json` fields that `runfile::Config` needs; a test adds its own.
#[allow(dead_code)] // Some test crates write no config.
pub fn base_config() -> serde_json::Value {
    serde_json::json!({
        "project_id": "example-project",
        "repo": "example-org/example-repo",
        "base_branch": "main",
        "paperclip_web_url": "http://127.0.0.1:1",
        "tree_task_limit": 12,
    })
}

/// Write a shell script that only the owner can run.
#[allow(dead_code)] // Some test crates only use TempDir.
pub fn executable(path: &Path, script: &str) {
    use std::os::unix::fs::PermissionsExt;

    fs::write(path, format!("#!/bin/sh\n{script}")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

#[allow(dead_code)] // Some test crates only use TempDir.
pub struct Running(pub Child);

impl Drop for Running {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

/// One HTTP/1.1 request of a fake server: the start line, the header lines, and the body that
/// `Content-Length` names.
#[allow(dead_code)] // Some test crates have no fake server.
pub fn read_http_request(reader: &mut impl BufRead) -> (String, Vec<String>, Vec<u8>) {
    let mut start = String::new();
    reader.read_line(&mut start).unwrap();

    let (mut headers, mut length) = (Vec::new(), 0);
    loop {
        let mut line = String::new();
        assert_ne!(
            reader.read_line(&mut line).unwrap(),
            0,
            "request ended early"
        );

        let line = line.trim_end().to_owned();
        if line.is_empty() {
            break;
        }
        if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
            length = value.trim().parse().unwrap();
        }
        headers.push(line);
    }

    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (start.trim_end().to_owned(), headers, body)
}

/// `headers` is empty or a run of `Name: value\r\n` lines.
#[allow(dead_code)] // Some test crates have no fake server.
pub fn write_http_response(
    stream: &mut impl Write,
    status: &str,
    headers: &str,
    body: &str,
) -> io::Result<()> {
    write!(
        stream,
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}
