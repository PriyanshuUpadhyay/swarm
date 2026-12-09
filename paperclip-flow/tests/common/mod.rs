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

/// A deadline for one library call that reads or starts a stand-in program.
#[allow(dead_code)] // Some test crates wait for no call.
pub fn deadline() -> std::time::Instant {
    std::time::Instant::now() + std::time::Duration::from_secs(10)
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

/// URL-safe base64 with no padding, as a JWT part.
#[allow(dead_code)] // Some test crates make no JWT.
pub fn base64url(bytes: &[u8]) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let mut value = 0_u32;
        for (index, byte) in chunk.iter().enumerate() {
            value |= u32::from(*byte) << (16 - 8 * index);
        }
        for index in 0..=chunk.len() {
            text.push(LETTERS[(value >> (18 - 6 * index) & 63) as usize] as char);
        }
    }
    text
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

/// A scratch keychain file; `security create-keychain` does not add it to the search list.
#[allow(dead_code)] // Some test crates use no Keychain.
pub struct ScratchKeychain(pub PathBuf);

#[allow(dead_code)] // Some test crates use no Keychain.
impl ScratchKeychain {
    pub fn new(dir: &Path) -> Self {
        let path = dir.join("scratch.keychain-db");
        let made = security(&["create-keychain", "-p", "scratch-only"], &path);
        assert!(made.status.success(), "{made:?}");
        Self(path)
    }

    pub fn read(&self, service: &str) -> Option<String> {
        let output = security(&["find-generic-password", "-s", service, "-w"], &self.0);
        output.status.success().then(|| {
            String::from_utf8(output.stdout)
                .unwrap()
                .trim_end()
                .to_owned()
        })
    }
}

impl Drop for ScratchKeychain {
    fn drop(&mut self) {
        security(&["delete-keychain"], &self.0);
    }
}

/// `security` with `args` and then the keychain file.
#[allow(dead_code)] // Some test crates use no Keychain.
pub fn security(args: &[&str], keychain: &Path) -> std::process::Output {
    std::process::Command::new("/usr/bin/security")
        .args(args)
        .arg(keychain)
        .output()
        .unwrap()
}

/// Each file under `dir` whose bytes hold `secret`; a symlink is not followed.
#[allow(dead_code)] // Some test crates search for no secret.
pub fn files_holding(dir: &Path, secret: &str) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            found.extend(files_holding(&path, secret));
        } else if String::from_utf8_lossy(&fs::read(&path).unwrap()).contains(secret) {
            found.push(path);
        }
    }
    found
}

#[allow(dead_code)] // Some test crates use no Paperclip stand-in.
pub type Calls = std::sync::Arc<std::sync::Mutex<Vec<(String, String, serde_json::Value)>>>;

/// A `local_trusted` Paperclip stand-in: `answer` gives the status and body of each request
/// but `GET /api/health`, and each request is recorded.
#[allow(dead_code)] // Some test crates use no Paperclip stand-in.
pub fn fake_paperclip(
    answer: impl Fn(&str, &str, &serde_json::Value) -> (u16, serde_json::Value) + Send + 'static,
) -> (String, Calls) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let calls = Calls::default();
    let recorded = calls.clone();

    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let (start, _, body) = read_http_request(&mut std::io::BufReader::new(&stream));
            let mut parts = start.split(' ');
            let (method, path) = (
                parts.next().unwrap().to_owned(),
                parts.next().unwrap().to_owned(),
            );

            let body: serde_json::Value =
                serde_json::from_slice(&body).unwrap_or(serde_json::Value::Null);
            let (status, reply) = if path == "/api/health" {
                (200, serde_json::json!({"deploymentMode": "local_trusted"}))
            } else {
                recorded
                    .lock()
                    .unwrap()
                    .push((method.clone(), path.clone(), body.clone()));
                answer(&method, &path, &body)
            };
            let _ =
                write_http_response(&mut stream, &format!("{status} X"), "", &reply.to_string());
        }
    });

    (url, calls)
}
