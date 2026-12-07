mod common;

use common::{
    Home,
    cli::{json, swarm_command, tool},
};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::Path;
use std::process::{Command, Output};

#[path = "claude_usage/expiry.rs"]
mod expiry;

const TOKEN: &str = "fake-secret-token-keep-private";

fn fixture(name: &str) -> Home {
    let home = Home::new(name);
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
    let mut command = swarm_command(home, args);
    command
        .env("USER", "test-owner")
        .env("SWARM_CLAUDE_CMD", home.join("bin/claude"))
        .env("SWARM_SECURITY_CMD", home.join("bin/security"))
        .env("SWARM_CURL_CMD", home.join("bin/curl"))
        .env("SWARM_CLAUDE_USAGE_URL", url)
        .env("PATH", "/usr/bin:/bin");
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
    let value = json(run(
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
fn usage_works_without_a_valid_profiles_file() {
    let home = fixture("no-roles-read");
    let profiles = home.join(".swarm/profiles.json");
    std::fs::write(home.join(".swarm/swarm-home"), "swarm\n").unwrap();
    std::fs::write(&profiles, "not JSON").unwrap();

    let output = run(&home, "http://127.0.0.1:9/unused", &["usage", "--json"]);

    json(&output);
    assert_eq!(std::fs::read_to_string(profiles).unwrap(), "not JSON");
}
