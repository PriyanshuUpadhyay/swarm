//! Bounded-timeout local tool, LaunchAgent, Keychain, and Composio probes.

use super::StepError;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const AUTODETECT_TIMEOUT: Duration = Duration::from_secs(20);

pub(in crate::serve::flow) fn probe_enabled() -> bool {
    !cfg!(test)
}

pub(super) fn run_with_timeout(
    program: &str,
    args: &[&str],
    stdin_bytes: Option<&[u8]>,
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(if stdin_bytes.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    let mut child = cmd.spawn().map_err(|e| format!("{program}: {e}"))?;
    if let Some(bytes) = stdin_bytes
        && let Some(mut stdin) = child.stdin.take()
    {
        let _ = stdin.write_all(bytes);
    }

    let deadline = Instant::now() + timeout;
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut out = String::new();
                let mut err = String::new();
                if let Some(mut s) = child.stdout.take() {
                    let _ = s.read_to_string(&mut out);
                }
                if let Some(mut s) = child.stderr.take() {
                    let _ = s.read_to_string(&mut err);
                }
                return Ok((status.code().unwrap_or(1), out, err));
            }
            Ok(None) => {
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("{program} timed out after {}s", timeout.as_secs()));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(format!("{program}: {e}")),
        }
    }
}

pub(in crate::serve::flow) fn probe_bridge_health(host: &str, port: u16) -> bool {
    let Ok(addr) = format!("{host}:{port}").parse::<SocketAddr>() else {
        return false;
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(1)) else {
        return false;
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(1)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(1)));
    let req = format!("GET /health HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return false;
    }
    let mut buf = [0u8; 512];
    let n = stream.read(&mut buf).unwrap_or(0);
    let head = String::from_utf8_lossy(&buf[..n]);
    head.contains("200 OK") && head.contains("\"mode\": \"swarm\"")
}

pub(in crate::serve::flow) fn probe_launchd_running(label: &str) -> bool {
    let uid = unsafe { libc::geteuid() };
    let target = format!("gui/{uid}/{label}");
    match run_with_timeout(
        "/bin/launchctl",
        &["print", &target],
        None,
        Duration::from_secs(2),
    ) {
        Ok((0, out, _)) => out.contains("state = running"),
        _ => false,
    }
}

pub(super) fn probe_keychain_secret(service: &str) -> bool {
    matches!(
        run_with_timeout(
            "/usr/bin/security",
            &["find-generic-password", "-s", service],
            None,
            Duration::from_secs(2),
        ),
        Ok((0, _, _))
    )
}

pub(super) fn probe_composio_cli(bin: &str) -> (bool, bool, String) {
    let ver = match run_with_timeout(bin, &["--version"], None, PROBE_TIMEOUT) {
        Ok((0, out, _)) => out.trim().to_owned(),
        _ => return (false, false, "composio CLI not found".into()),
    };
    match run_with_timeout(bin, &["whoami"], None, PROBE_TIMEOUT) {
        Ok((0, out, _)) => {
            let line = out
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("logged in");
            (true, true, format!("composio {ver} · {line}"))
        }
        _ => (
            true,
            false,
            format!("composio {ver} installed, not logged in"),
        ),
    }
}

pub(super) fn probe_gh_user(gh_bin: &str) -> Option<String> {
    let (0, out, _) = run_with_timeout(
        gh_bin,
        &["api", "user", "--jq", ".login"],
        None,
        PROBE_TIMEOUT,
    )
    .ok()?
    else {
        return None;
    };
    let login = out.trim();
    (!login.is_empty()).then(|| login.to_owned())
}

pub(super) fn autodetect_slack(composio_bin: &str) -> Result<Value, StepError> {
    let parse_json = |stdout: &str| -> Result<Value, StepError> {
        let start = stdout.find('{').ok_or_else(|| {
            StepError::Failed(
                "Composio returned non-JSON output. Confirm `composio link slack` succeeded."
                    .into(),
            )
        })?;
        serde_json::from_str(&stdout[start..])
            .map_err(|e| StepError::Failed(format!("Could not parse Composio JSON: {e}")))
    };

    let (code, out, err) = run_with_timeout(
        composio_bin,
        &["execute", "SLACK_AUTH_TEST", "-d", "{}"],
        None,
        AUTODETECT_TIMEOUT,
    )
    .map_err(StepError::Failed)?;
    if code != 0 {
        return Err(StepError::Failed(format!(
            "Could not reach Slack through Composio (run `composio link slack` first): {}",
            err.trim()
        )));
    }
    let auth = parse_json(&out)?;
    let data = auth.get("data").unwrap_or(&auth);
    let team_id = data["team_id"].as_str().unwrap_or_default().to_owned();
    let user_id = data["user_id"].as_str().unwrap_or_default().to_owned();
    let workspace_url = data["url"]
        .as_str()
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_owned();
    let user_name = data["user"].as_str().unwrap_or_default().to_owned();

    let mut dm_id = String::new();
    if !user_id.is_empty() {
        let payload = json!({ "users": user_id }).to_string();
        if let Ok((0, dm_out, _)) = run_with_timeout(
            composio_bin,
            &["execute", "SLACK_OPEN_DM", "-d", &payload],
            None,
            AUTODETECT_TIMEOUT,
        ) && let Ok(dm_json) = parse_json(&dm_out)
        {
            let dm_data = dm_json.get("data").unwrap_or(&dm_json);
            dm_id = dm_data["channel"]["id"]
                .as_str()
                .or_else(|| dm_data["id"].as_str())
                .unwrap_or_default()
                .to_owned();
        }
    }

    Ok(json!({
        "notice": format!(
            "Detected Slack team {} · user {} ({}){}.",
            if team_id.is_empty() { "unknown" } else { &team_id },
            if user_id.is_empty() { "unknown" } else { &user_id },
            if user_name.is_empty() { "unnamed" } else { &user_name },
            if dm_id.is_empty() { String::new() } else { format!(" · self-DM {dm_id}") }
        ),
        "detected": {
            "team_id": team_id,
            "workspace_url": workspace_url,
            "user_id": user_id,
            "mention_name": user_name,
            "draft_dm_channel_id": dm_id,
        }
    }))
}
