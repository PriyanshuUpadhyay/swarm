//! Bounded-timeout local tool, LaunchAgent, Keychain, and Composio probes.

use super::StepError;
use serde_json::{Value, json};
use std::io::{ErrorKind, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::process::Command;
use std::time::{Duration, Instant};
use swarm::process::{Limit, Outcome};

const PROBE_TIMEOUT: Duration = Duration::from_secs(6);
const AUTODETECT_TIMEOUT: Duration = Duration::from_secs(12);
const HEALTH_TIMEOUT: Duration = Duration::from_secs(1);
pub(in crate::serve::flow) const RESEND_PR_TIMEOUT_SECS: u64 = 18;
const RESEND_PR_TIMEOUT: Duration = Duration::from_secs(RESEND_PR_TIMEOUT_SECS);
const BRIDGE_REPLY_MAX_BYTES: usize = 4096;
const REFRESH_HINT: &str = "Refresh Flow to check the dispatch queue.";

pub(in crate::serve::flow) fn probe_enabled() -> bool {
    !cfg!(test)
}

pub(super) fn run_cmd(
    program: &str,
    args: &[&str],
    timeout: Duration,
) -> Result<(i32, String, String), String> {
    let mut cmd = Command::new(program);
    cmd.args(args);

    match swarm::process::run(&mut cmd, Limit::until(Instant::now() + timeout)) {
        Ok(Outcome::Exited(out, _)) => Ok((
            out.status.code().unwrap_or(1),
            String::from_utf8_lossy(&out.stdout).into_owned(),
            String::from_utf8_lossy(&out.stderr).into_owned(),
        )),
        Ok(Outcome::TimedOut) => Err(format!("{program} timed out after {}s", timeout.as_secs())),
        Err(err) => Err(format!("{program}: {err}")),
    }
}

fn bridge_addr(host: &str, port: u16) -> Option<SocketAddr> {
    format!("{host}:{port}").parse::<SocketAddr>().ok()
}

enum BridgePostError {
    InvalidHost,
    NonLoopbackHost,
    ConnectFailed,
    WriteFailed,
    TimedOut,
    ReadFailed,
}

fn send_bridge_request(
    addr: SocketAddr,
    req: &str,
    timeout: Duration,
) -> Result<String, BridgePostError> {
    let deadline = Instant::now() + timeout;
    let mut stream =
        TcpStream::connect_timeout(&addr, timeout).map_err(|_| BridgePostError::ConnectFailed)?;

    let _ = stream.set_write_timeout(Some(timeout));
    stream
        .write_all(req.as_bytes())
        .map_err(|_| BridgePostError::WriteFailed)?;

    // Read headers and body across separate writes under one total wall-clock deadline.
    let mut buf = Vec::new();
    let mut chunk = [0u8; 512];

    while buf.len() < BRIDGE_REPLY_MAX_BYTES {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            return Err(BridgePostError::TimedOut);
        };
        if remaining.is_zero() || stream.set_read_timeout(Some(remaining)).is_err() {
            return Err(BridgePostError::TimedOut);
        }

        let cap = (BRIDGE_REPLY_MAX_BYTES - buf.len()).min(chunk.len());
        match stream.read(&mut chunk[..cap]) {
            Ok(0) => break,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
            Err(err) if matches!(err.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock) => {
                return Err(BridgePostError::TimedOut);
            }
            Err(_) => return Err(BridgePostError::ReadFailed),
        }
    }

    Ok(String::from_utf8_lossy(&buf).into_owned())
}

fn post_bridge_loopback(
    host: &str,
    port: u16,
    path: &str,
    token: &str,
    body: Option<&str>,
    timeout: Duration,
) -> Result<String, BridgePostError> {
    let addr = bridge_addr(host, port).ok_or(BridgePostError::InvalidHost)?;
    if !addr.ip().is_loopback() {
        return Err(BridgePostError::NonLoopbackHost);
    }

    let payload = body.unwrap_or("");
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: {host}:{port}\r\nAuthorization: Bearer {token}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{payload}",
        payload.len()
    );

    send_bridge_request(addr, &req, timeout)
}

pub(in crate::serve::flow) fn probe_bridge_health(host: &str, port: u16) -> bool {
    let Some(addr) = bridge_addr(host, port) else {
        return false;
    };
    let req = format!("GET /health HTTP/1.1\r\nHost: {host}:{port}\r\nConnection: close\r\n\r\n");
    send_bridge_request(addr, &req, HEALTH_TIMEOUT)
        .ok()
        .is_some_and(|reply| reply.contains("200 OK") && reply.contains("\"mode\": \"swarm\""))
}

pub(in crate::serve::flow) fn nudge_bridge_pump(host: &str, port: u16, token: &str) {
    let _ = post_bridge_loopback(host, port, "/pump", token, None, HEALTH_TIMEOUT);
}

pub(in crate::serve::flow) enum BridgeResendError {
    BadRequest(String),
    NotFound(String),
    Conflict(String),
    Unavailable(String),
    Failed(String),
}

impl From<BridgePostError> for BridgeResendError {
    fn from(err: BridgePostError) -> Self {
        match err {
            BridgePostError::InvalidHost => {
                Self::Failed("Flow bridge listen address is invalid.".into())
            }
            BridgePostError::NonLoopbackHost => Self::Failed(
                "Flow bridge listen_host must be a loopback address to resend PRs.".into(),
            ),
            BridgePostError::ConnectFailed => Self::Unavailable(
                "Local Flow bridge is not running. Start it in Setup to resend GitHub PR events."
                    .into(),
            ),

            BridgePostError::WriteFailed => {
                Self::Failed("Could not send resend request to the local Flow bridge.".into())
            }
            BridgePostError::TimedOut => Self::Failed(format!(
                "Timed out waiting for the Flow bridge to finish resending. {REFRESH_HINT}"
            )),
            BridgePostError::ReadFailed => Self::Failed(format!(
                "Lost connection while reading Flow bridge resend response. {REFRESH_HINT}"
            )),
        }
    }
}

pub(in crate::serve::flow) fn request_bridge_resend_pr(
    host: &str,
    port: u16,
    token: &str,
    pr_number: i64,
    item_key: &str,
    event_key: Option<&str>,
) -> Result<(), BridgeResendError> {
    let body = json!({
        "pr_number": pr_number,
        "item_key": item_key,
        "event_key": event_key,
    })
    .to_string();

    let reply = post_bridge_loopback(
        host,
        port,
        "/resend-pr",
        token,
        Some(&body),
        RESEND_PR_TIMEOUT,
    )?;

    let status_code = reply
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .unwrap_or(0);

    if status_code == 200 {
        return Ok(());
    }

    let resp_body = reply
        .split_once("\r\n\r\n")
        .or_else(|| reply.split_once("\n\n"))
        .map(|(_, b)| b)
        .unwrap_or("");
    let err_msg = serde_json::from_str::<Value>(resp_body)
        .ok()
        .and_then(|v| v["error"].as_str().map(str::to_owned))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| format!("Flow bridge rejected PR resend (HTTP {status_code})."));

    match status_code {
        400 => Err(BridgeResendError::BadRequest(err_msg)),
        404 if err_msg == "not found" => Err(BridgeResendError::Unavailable(
            "Flow bridge needs an update. Open Setup and update the bridge to resend GitHub PR events."
                .into(),
        )),
        404 => Err(BridgeResendError::NotFound(err_msg)),
        409 => Err(BridgeResendError::Conflict(err_msg)),
        503 => Err(BridgeResendError::Unavailable(err_msg)),
        0 => Err(BridgeResendError::Failed(format!(
            "Flow bridge closed the connection before confirming resend. {REFRESH_HINT}"
        ))),
        _ => Err(BridgeResendError::Failed(err_msg)),
    }
}

pub(in crate::serve::flow) fn probe_launchd_running(label: &str) -> bool {
    let target = swarm::hud::service_target_for(label);
    match run_cmd(
        "/bin/launchctl",
        &["print", &target],
        Duration::from_secs(2),
    ) {
        Ok((0, out, _)) => swarm::hud::running(&out),
        _ => false,
    }
}

pub(super) fn probe_keychain_secret(service: &str) -> bool {
    swarm::keys::saved_service(service)
}

pub(super) enum ComposioCliState {
    Missing,
    Unauthenticated(String),
    Error(String),
    Ready(String),
}

pub(super) fn probe_composio_cli(bin: &str) -> ComposioCliState {
    let ver = match run_cmd(bin, &["--version"], PROBE_TIMEOUT) {
        Ok((0, out, _)) => out.trim().to_owned(),
        _ => return ComposioCliState::Missing,
    };

    match run_cmd(bin, &["whoami"], PROBE_TIMEOUT) {
        Ok((0, out, _)) => {
            let line = out
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .unwrap_or("logged in");
            ComposioCliState::Ready(format!("composio {ver} · {line}"))
        }
        Ok(_) => {
            ComposioCliState::Unauthenticated(format!("composio {ver} installed, not logged in"))
        }
        Err(err) => ComposioCliState::Error(format!("composio {ver} status unknown ({err})")),
    }
}

pub(super) fn probe_gh_user(gh_bin: &str) -> Option<String> {
    let (0, out, _) = run_cmd(gh_bin, &["api", "user", "--jq", ".login"], PROBE_TIMEOUT).ok()?
    else {
        return None;
    };

    let login = out.trim();
    (!login.is_empty()).then(|| login.to_owned())
}

fn parse_composio_json(stdout: &str) -> Result<Value, StepError> {
    let start = stdout.find('{').ok_or_else(|| {
        StepError::Failed(
            "Composio returned non-JSON output. Confirm `composio link slack` succeeded.".into(),
        )
    })?;

    serde_json::from_str(&stdout[start..])
        .map_err(|e| StepError::Failed(format!("Could not parse Composio JSON: {e}")))
}

fn detect_self_dm(composio_bin: &str, user_id: &str) -> String {
    if user_id.is_empty() {
        return String::new();
    }

    let payload = json!({ "users": user_id }).to_string();
    let Ok((0, dm_out, _)) = run_cmd(
        composio_bin,
        &["execute", "SLACK_OPEN_DM", "-d", &payload],
        AUTODETECT_TIMEOUT,
    ) else {
        return String::new();
    };

    let Ok(dm_json) = parse_composio_json(&dm_out) else {
        return String::new();
    };

    let dm_data = dm_json.get("data").unwrap_or(&dm_json);
    dm_data["channel"]["id"]
        .as_str()
        .or_else(|| dm_data["id"].as_str())
        .unwrap_or_default()
        .to_owned()
}

pub(super) fn autodetect_slack(composio_bin: &str) -> Result<Value, StepError> {
    let (code, out, err) = run_cmd(
        composio_bin,
        &["execute", "SLACK_AUTH_TEST", "-d", "{}"],
        AUTODETECT_TIMEOUT,
    )
    .map_err(StepError::Failed)?;

    if code != 0 {
        return Err(StepError::Failed(format!(
            "Could not reach Slack through Composio (run `composio link slack` first): {}",
            err.trim()
        )));
    }

    let auth = parse_composio_json(&out)?;
    let data = auth.get("data").unwrap_or(&auth);
    let team_id = data["team_id"].as_str().unwrap_or_default().to_owned();
    let user_id = data["user_id"].as_str().unwrap_or_default().to_owned();
    let workspace_url = data["url"]
        .as_str()
        .unwrap_or_default()
        .trim_end_matches('/')
        .to_owned();
    let user_name = data["user"].as_str().unwrap_or_default().to_owned();

    let dm_id = detect_self_dm(composio_bin, &user_id);

    let team_label = if team_id.is_empty() {
        "unknown"
    } else {
        &team_id
    };
    let user_label = if user_id.is_empty() {
        "unknown"
    } else {
        &user_id
    };

    let name_label = if user_name.is_empty() {
        "unnamed"
    } else {
        &user_name
    };
    let dm_suffix = if dm_id.is_empty() {
        String::new()
    } else {
        format!(" · self-DM {dm_id}")
    };

    Ok(json!({
        "notice": format!("Detected Slack team {team_label} · user {user_label} ({name_label}){dm_suffix}."),
        "detected": {
            "team_id": team_id,
            "workspace_url": workspace_url,
            "user_id": user_id,
            "mention_name": user_name,
            "draft_dm_channel_id": dm_id,
        }
    }))
}
