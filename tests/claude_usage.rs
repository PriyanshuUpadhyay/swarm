use std::io::{Read, Write};
use std::net::TcpListener;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

#[path = "claude_usage/expiry.rs"]
mod expiry;

const TOKEN: &str = "fake-secret-token-keep-private";

fn tool(home: &Path, name: &str, body: &str) {
    let path = home.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn fixture(name: &str) -> PathBuf {
    let home =
        std::env::temp_dir().join(format!("swarm-claude-usage-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(home.join(".swarm")).unwrap();
    std::fs::write(
        home.join(".curlrc"),
        format!(
            "location\ntrace-ascii = \"{}/curl-trace\"\n",
            home.display()
        ),
    )
    .unwrap();
    tool(&home, "claude", r#"echo '{"loggedIn":true,"email":"a@b"}'"#);
    tool(
        &home,
        "security",
        &format!(
            "printf '%s\\n' \"$*\" >> \"$HOME/security-args\"\necho '{TOKEN}' >&2\necho '{{\"claudeAiOauth\":{{\"accessToken\":\"{TOKEN}\"}}}}'"
        ),
    );
    tool(
        &home,
        "curl",
        "printf '%s\\n' \"$*\" >> \"$HOME/curl-args\"\nexec /usr/bin/curl \"$@\"",
    );
    home
}

fn run(home: &Path, url: &str, args: &[&str]) -> Output {
    command(home, url, args).output().unwrap()
}

fn command(home: &Path, url: &str, args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_swarm"));
    command
        .env_clear()
        .env("HOME", home)
        .env("SWARM_HOME", home)
        .env("USER", "test-owner")
        .env("SWARM_CLAUDE_CMD", home.join("claude"))
        .env("SWARM_SECURITY_CMD", home.join("security"))
        .env("SWARM_CURL_CMD", home.join("curl"))
        .env("SWARM_CLAUDE_USAGE_URL", url)
        .env("PATH", "/usr/bin:/bin")
        .args(args);
    command
}

fn server(status: &str, headers: &str, body: &str) -> (String, std::thread::JoinHandle<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/usage", listener.local_addr().unwrap());
    let response = format!(
        "HTTP/1.1 {status}\r\n{headers}Content-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let handle = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        stream
            .set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
        let mut request = Vec::new();
        while !request.ends_with(b"\r\n\r\n") {
            let mut byte = [0];
            stream.read_exact(&mut byte).unwrap();
            request.push(byte[0]);
        }
        stream.write_all(response.as_bytes()).unwrap();
        String::from_utf8(request).unwrap()
    });
    (url, handle)
}

fn usage(output: &Output) -> serde_json::Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(!String::from_utf8_lossy(&output.stdout).contains(TOKEN));
    assert!(!String::from_utf8_lossy(&output.stderr).contains(TOKEN));
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn redirects_are_not_followed() {
    let home = fixture("redirect");
    let destination = TcpListener::bind("127.0.0.1:0").unwrap();
    destination.set_nonblocking(true).unwrap();
    let (url, request) = server(
        "302 Found",
        &format!(
            "Location: http://{}/secret\r\n",
            destination.local_addr().unwrap()
        ),
        TOKEN,
    );
    let value = usage(&run(
        &home,
        &url,
        &["usage", "--refresh", "--provider", "claude", "--json"],
    ));
    request.join().unwrap();
    assert_eq!(value["meters"][0]["state"], "failed");
    assert_eq!(
        destination.accept().unwrap_err().kind(),
        std::io::ErrorKind::WouldBlock
    );
}

#[test]
fn a_usage_read_does_not_read_the_roles_config() {
    let home = fixture("no-roles-read");
    let roles = home.join(".config/agent-routing/roles.json");
    std::fs::create_dir_all(roles.parent().unwrap()).unwrap();
    std::fs::write(
        &roles,
        r#"{"routes":{"chat":["claude-opus"]},"runners":{"claude-opus":{"provider":"claude","model":"opus","effort":"high"}}}"#,
    )
    .unwrap();
    let profiles = home.join(".swarm/profiles.json");
    let output = run(&home, "http://127.0.0.1:9/unused", &["usage", "--json"]);
    usage(&output);
    assert!(!profiles.exists());
    // The listing reads it: a real import.
    let listing = run(
        &home,
        "http://127.0.0.1:9/unused",
        &["accounts", "--provider", "claude", "--json"],
    );
    assert!(listing.status.success());
    assert!(profiles.exists());
    // A config newer than the import: only a reader of it says so.
    std::fs::File::options()
        .write(true)
        .open(&roles)
        .unwrap()
        .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(10))
        .unwrap();
    for args in [
        &["usage", "--json"][..],
        &["usage", "--refresh", "--provider", "claude", "--json"][..],
    ] {
        let output = run(&home, "http://127.0.0.1:9/unused", args);
        assert!(
            !String::from_utf8_lossy(&output.stderr).contains("changed after import"),
            "{args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    let listing = run(
        &home,
        "http://127.0.0.1:9/unused",
        &["accounts", "--provider", "claude", "--json"],
    );
    assert!(String::from_utf8_lossy(&listing.stderr).contains("changed after import"));
}
