//! ACP JSON-RPC handshake, inbound event loop, and live-stream / SQLite state updates (ADR 0184).

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::acp::{
    AcpSpawnConfig, AcpState, StoreCtx, append_debug, error_text, send_rpc, store_host_state,
    write_atomic,
};
use super::acp_prompt::{parse_elicitation, parse_permission};
use super::attach::Viewers;
use super::lock;
use serde_json::{Value, json};
use std::path::Path;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, SyncSender};
use std::time::{Duration, Instant};
use swarm::agent_state::AgentState;

/// Handshake budget for booting `agy acp` (including language server startup).
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// Per-config RPC budget after the session is open.
const CONFIG_TIMEOUT: Duration = Duration::from_secs(10);

pub(super) fn run_handshake(
    stdin: &SyncSender<String>,
    lines: &Receiver<String>,
    config: &AcpSpawnConfig,
) -> Result<String, String> {
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": {
                "elicitation": { "form": {}, "url": {} },
            },
            "clientInfo": { "name": "swarm", "version": env!("CARGO_PKG_VERSION") },
        },
    });
    send_rpc(stdin, &init)?;
    let init_resp = wait_response(lines, 1, deadline)?;
    if let Some(err) = init_resp.get("error") {
        return Err(format!("agy acp initialize failed: {}", error_text(err)));
    }

    let (method, params) = match config.resume_id.as_deref() {
        Some(id) if !id.is_empty() => (
            "session/resume",
            json!({ "sessionId": id, "cwd": config.cwd, "mcpServers": [] }),
        ),
        _ => (
            "session/new",
            json!({ "cwd": config.cwd, "mcpServers": [] }),
        ),
    };
    send_rpc(
        stdin,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": method, "params": params }),
    )?;
    let session_resp = wait_response(lines, 2, deadline)?;
    if let Some(err) = session_resp.get("error") {
        return Err(format!("agy acp {method} failed: {}", error_text(err)));
    }
    let session_id = session_resp["result"]["sessionId"]
        .as_str()
        .filter(|id| !id.is_empty())
        .ok_or_else(|| format!("agy acp {method} returned no sessionId"))?
        .to_owned();

    let mut next_id = 3_u64;
    if let Some(model) = config
        .model
        .as_deref()
        .filter(|m| !m.is_empty() && *m != "default")
    {
        let cfg_deadline = Instant::now() + CONFIG_TIMEOUT;
        send_rpc(
            stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": next_id,
                "method": "session/set_model",
                "params": { "sessionId": session_id, "modelId": model },
            }),
        )?;
        let _ = wait_response(lines, next_id, cfg_deadline);
        next_id += 1;
    }
    if let Some(effort) = config.effort.as_deref().filter(|e| !e.is_empty()) {
        let cfg_deadline = Instant::now() + CONFIG_TIMEOUT;
        send_rpc(
            stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": next_id,
                "method": "session/set_config_option",
                "params": { "sessionId": session_id, "configId": "thought_level", "value": effort },
            }),
        )?;
        let _ = wait_response(lines, next_id, cfg_deadline);
        next_id += 1;
    }
    if let Some(mode) = config.mode.as_deref().filter(|m| !m.is_empty()) {
        let cfg_deadline = Instant::now() + CONFIG_TIMEOUT;
        send_rpc(
            stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": next_id,
                "method": "session/set_config_option",
                "params": { "sessionId": session_id, "configId": "mode", "value": mode },
            }),
        )?;
        let _ = wait_response(lines, next_id, cfg_deadline);
    }

    Ok(session_id)
}

fn wait_response(lines: &Receiver<String>, id: u64, deadline: Instant) -> Result<Value, String> {
    loop {
        let left = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| format!("agy acp timed out waiting for rpc id {id}"))?;
        let line = lines
            .recv_timeout(left)
            .map_err(|_| format!("agy acp exited or timed out waiting for rpc id {id}"))?;
        let Ok(value) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if value.get("id").and_then(Value::as_u64) == Some(id)
            && (value.get("result").is_some() || value.get("error").is_some())
        {
            return Ok(value);
        }
    }
}

pub(super) fn read_loop(
    lines: Receiver<String>,
    stdin: &SyncSender<String>,
    state: &Mutex<AcpState>,
    activity: &AtomicU64,
    viewers: &Viewers,
    live_file: &Path,
    store_ctx: &StoreCtx,
) {
    for line in lines {
        if let Ok(now) = crate::cli::unix_now() {
            activity.store(now as u64, Ordering::Relaxed);
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            if let Some(rpc_id) = msg.get("id") {
                handle_server_request(
                    method,
                    rpc_id.clone(),
                    &msg["params"],
                    stdin,
                    state,
                    viewers,
                    live_file,
                    store_ctx,
                );
            } else if method == "session/update" {
                handle_update(&msg["params"]["update"], state, viewers, live_file);
            }
        } else if let Some(id) = msg.get("id").and_then(Value::as_u64)
            && (msg.get("result").is_some() || msg.get("error").is_some())
        {
            handle_prompt_response(id, &msg, state, viewers, live_file, store_ctx);
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "Inbound RPC dispatch carries shared host state handles."
)]
fn handle_server_request(
    method: &str,
    rpc_id: Value,
    params: &Value,
    stdin: &SyncSender<String>,
    state: &Mutex<AcpState>,
    viewers: &Viewers,
    live_file: &Path,
    store_ctx: &StoreCtx,
) {
    let parsed = match method {
        "elicitation/create" => parse_elicitation(rpc_id.clone(), params),
        "session/request_permission" => parse_permission(rpc_id.clone(), params),
        _ => {
            let _ = send_rpc(
                stdin,
                &json!({
                    "jsonrpc": "2.0",
                    "id": rpc_id,
                    "error": { "code": -32601, "message": format!("unsupported method {method}") },
                }),
            );
            return;
        }
    };
    let Some(dialog) = parsed else {
        let reply = if method == "elicitation/create" {
            json!({ "jsonrpc": "2.0", "id": rpc_id, "result": { "action": "decline" } })
        } else {
            json!({ "jsonrpc": "2.0", "id": rpc_id, "result": { "outcome": { "outcome": "cancelled" } } })
        };
        let _ = send_rpc(stdin, &reply);
        return;
    };
    let kind = dialog.wait_kind();
    let preview = dialog.to_prompt().question;
    {
        let mut guard = lock(state);
        guard.pending = Some(dialog);
        guard.agent_state = AgentState::waiting(Some(kind));
        guard.live_thinking.clear();
        guard.live_text.clear();
    }
    let _ = write_atomic(live_file, "");
    append_debug(
        state,
        viewers,
        &format!(
            "\r\n[waiting ({})]: {}\r\n",
            kind.as_str(),
            preview.replace('\n', "\r\n")
        ),
    );
    store_host_state(store_ctx, &AgentState::waiting(Some(kind)));
}

fn handle_update(update: &Value, state: &Mutex<AcpState>, viewers: &Viewers, live_file: &Path) {
    let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str) else {
        return;
    };
    match kind {
        "agent_thought_chunk" => {
            if let Some(chunk) = update["content"]["text"].as_str()
                && !chunk.is_empty()
            {
                let payload = {
                    let mut guard = lock(state);
                    if !matches!(guard.agent_state, AgentState::Waiting { .. }) {
                        guard.agent_state = AgentState::Working;
                    }
                    guard.live_thinking.push_str(chunk);
                    live_payload(&guard)
                };
                let _ = write_atomic(live_file, &payload);
                append_debug(state, viewers, &chunk.replace('\n', "\r\n"));
            }
        }
        "agent_message_chunk" => {
            if let Some(chunk) = update["content"]["text"].as_str()
                && !chunk.is_empty()
            {
                let payload = {
                    let mut guard = lock(state);
                    if !matches!(guard.agent_state, AgentState::Waiting { .. }) {
                        guard.agent_state = AgentState::Working;
                    }
                    guard.live_text.push_str(chunk);
                    live_payload(&guard)
                };
                let _ = write_atomic(live_file, &payload);
                append_debug(state, viewers, &chunk.replace('\n', "\r\n"));
            }
        }
        "tool_call" => {
            let name = update["name"].as_str().unwrap_or("tool");
            let title = update["title"].as_str().unwrap_or("");
            {
                let mut guard = lock(state);
                guard.live_thinking.clear();
                guard.live_text.clear();
            }
            let _ = write_atomic(live_file, "");
            append_debug(state, viewers, &format!("\r\n[tool {name}] {title}\r\n"));
        }
        "tool_call_update" => {
            let name = update["name"].as_str().unwrap_or("tool");
            let status = update["status"].as_str().unwrap_or("");
            if matches!(status, "completed" | "failed") {
                append_debug(state, viewers, &format!("[tool {name}: {status}]\r\n"));
            }
        }
        _ => {}
    }
}

fn handle_prompt_response(
    id: u64,
    msg: &Value,
    state: &Mutex<AcpState>,
    viewers: &Viewers,
    live_file: &Path,
    store_ctx: &StoreCtx,
) {
    let report = {
        let mut guard = lock(state);
        if guard.active_prompt_id != Some(id) {
            return;
        }
        guard.active_prompt_id = None;
        guard.pending = None;
        guard.live_thinking.clear();
        guard.live_text.clear();
        if let Some(err) = msg.get("error") {
            let text = error_text(err);
            guard.agent_state = AgentState::Failed(Some(text.clone()));
            Some(AgentState::Failed(Some(text)))
        } else {
            let stop = msg["result"]["stopReason"].as_str().unwrap_or("end_turn");
            guard.agent_state = AgentState::Idle;
            Some(AgentState::Done {
                reply: None,
                by_owner: stop == "cancelled",
            })
        }
    };
    let _ = write_atomic(live_file, "");
    if let Some(report) = report {
        append_debug(
            state,
            viewers,
            &format!("\r\n[turn {}]\r\n", report.as_sql()),
        );
        store_host_state(store_ctx, &report);
    }
}

fn live_payload(guard: &AcpState) -> String {
    json!({
        "thinking": guard.live_thinking,
        "text": guard.live_text,
    })
    .to_string()
}
