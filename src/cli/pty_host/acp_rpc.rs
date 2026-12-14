//! ACP JSON-RPC handshake, inbound event loop, and live-stream / SQLite state updates (ADR 0184).

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::acp::{
    AcpSpawnConfig, AcpState, PromptRetryCtx, append_debug, error_text, prompt_request, send_rpc,
    store_host_state,
};
use super::acp_permission::parse_permission;
use super::acp_prompt::parse_elicitation;
use super::lock;
use serde_json::{Value, json};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, SyncSender};
use std::time::{Duration, Instant};
use swarm::agent_state::AgentState;

/// Handshake budget for booting `agy acp` (including language server startup).
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(30);
/// Per-config RPC budget after the session is open.
const CONFIG_TIMEOUT: Duration = Duration::from_secs(10);
/// Upstream 404 body that `agy` (`1.5.27`) treats as non-retryable.
const AGY_NOT_FOUND_404: &str = "NOT_FOUND (code 404): Requested entity was not found.";
/// Exact standalone `agent_message_chunk` emitted by `agy acp` before `end_turn` on that 404.
const AGY_NOT_FOUND_404_CHUNK: &str = "⚠ NOT_FOUND (code 404): Requested entity was not found.";

pub(super) fn run_handshake(
    stdin: &SyncSender<String>,
    lines: &Receiver<String>,
    config: &AcpSpawnConfig,
    pane: &str,
) -> Result<String, String> {
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let mcp_servers = acp_mcp_servers(config, pane);
    // Omit ACP `elicitation` whenever Swarm's `ask_user_question` MCP server is attached; keep it
    // as a fallback when no MCP server is wired (e.g. an older `acp.json` without `swarm_bin`).
    let client_capabilities = if mcp_servers.is_empty() {
        json!({ "elicitation": { "form": {} } })
    } else {
        json!({})
    };

    let init = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "initialize",
        "params": {
            "protocolVersion": 1,
            "clientCapabilities": client_capabilities,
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
            json!({ "sessionId": id, "cwd": config.cwd, "mcpServers": mcp_servers }),
        ),
        _ => (
            "session/new",
            json!({ "cwd": config.cwd, "mcpServers": mcp_servers }),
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
        let cfg_deadline = deadline.min(Instant::now() + CONFIG_TIMEOUT);
        send_rpc(
            stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": next_id,
                "method": "session/set_model",
                "params": { "sessionId": session_id, "modelId": model },
            }),
        )?;
        wait_response(lines, next_id, cfg_deadline)?;
        next_id += 1;
    }
    if let Some(effort) = config.effort.as_deref().filter(|e| !e.is_empty()) {
        let cfg_deadline = deadline.min(Instant::now() + CONFIG_TIMEOUT);
        send_rpc(
            stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": next_id,
                "method": "session/set_config_option",
                "params": { "sessionId": session_id, "configId": "thought_level", "value": effort },
            }),
        )?;
        wait_response(lines, next_id, cfg_deadline)?;
        next_id += 1;
    }
    if let Some(mode) = config.mode.as_deref().filter(|m| !m.is_empty()) {
        let cfg_deadline = deadline.min(Instant::now() + CONFIG_TIMEOUT);
        send_rpc(
            stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": next_id,
                "method": "session/set_config_option",
                "params": { "sessionId": session_id, "configId": "mode", "value": mode },
            }),
        )?;
        wait_response(lines, next_id, cfg_deadline)?;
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

pub(super) fn read_loop(lines: Receiver<String>, ctx: &PromptRetryCtx) {
    for line in lines {
        if let Ok(now) = crate::cli::unix_now() {
            ctx.activity.store(now as u64, Ordering::Relaxed);
        }
        let Ok(msg) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        if let Some(method) = msg.get("method").and_then(Value::as_str) {
            if let Some(rpc_id) = msg.get("id") {
                handle_server_request(method, rpc_id.clone(), &msg["params"], ctx);
            } else if method == "session/update" {
                handle_update(&msg["params"]["update"], ctx);
            }
        } else if let Some(id) = msg.get("id").and_then(Value::as_u64)
            && (msg.get("result").is_some() || msg.get("error").is_some())
        {
            handle_prompt_response(id, &msg, ctx);
        }
    }
}

fn handle_server_request(method: &str, rpc_id: Value, params: &Value, ctx: &PromptRetryCtx) {
    let parsed = match method {
        "elicitation/create" => parse_elicitation(rpc_id.clone(), params),
        "session/request_permission" => parse_permission(rpc_id.clone(), params),
        _ => {
            let _ = send_rpc(
                &ctx.stdin,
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
        let _ = send_rpc(&ctx.stdin, &reply);
        return;
    };

    let kind = dialog.wait_kind();
    let preview = dialog.to_prompt().question;
    {
        let mut guard = lock(&ctx.state);
        guard.pending = Some(dialog);
        guard.agent_state = AgentState::waiting(Some(kind));
        guard.live_thinking.clear();
        guard.live_text.clear();
        guard.last_chunk_was_not_found_404 = false;
    }

    ctx.live_file.write("");
    append_debug(
        &ctx.state,
        &ctx.viewers,
        &format!(
            "\r\n[waiting ({})]: {}\r\n",
            kind.as_str(),
            preview.replace('\n', "\r\n")
        ),
    );
    store_host_state(&ctx.store_ctx, &AgentState::waiting(Some(kind)));
}

fn handle_update(update: &Value, ctx: &PromptRetryCtx) {
    let Some(kind) = update.get("sessionUpdate").and_then(Value::as_str) else {
        return;
    };

    match kind {
        "agent_thought_chunk" => {
            if let Some(chunk) = update["content"]["text"].as_str()
                && !chunk.is_empty()
            {
                let payload = {
                    let mut guard = lock(&ctx.state);
                    if !matches!(guard.agent_state, AgentState::Waiting { .. }) {
                        guard.agent_state = AgentState::Working;
                    }
                    guard.last_chunk_was_not_found_404 = false;
                    guard.live_thinking.push_str(chunk);
                    live_payload(&guard)
                };

                ctx.live_file.write(&payload);
                append_debug(&ctx.state, &ctx.viewers, &chunk.replace('\n', "\r\n"));
            }
        }

        "agent_message_chunk" => {
            if let Some(chunk) = update["content"]["text"].as_str()
                && !chunk.is_empty()
            {
                let payload = {
                    let mut guard = lock(&ctx.state);
                    if !matches!(guard.agent_state, AgentState::Waiting { .. }) {
                        guard.agent_state = AgentState::Working;
                    }
                    if !chunk.trim().is_empty() {
                        guard.last_chunk_was_not_found_404 = is_not_found_404_chunk(chunk);
                    }
                    guard.live_text.push_str(chunk);
                    live_payload(&guard)
                };

                ctx.live_file.write(&payload);
                append_debug(&ctx.state, &ctx.viewers, &chunk.replace('\n', "\r\n"));
            }
        }

        "tool_call" => {
            let name = update["name"].as_str().unwrap_or("tool");
            let title = update["title"].as_str().unwrap_or("");
            {
                let mut guard = lock(&ctx.state);
                guard.live_thinking.clear();
                guard.live_text.clear();
                guard.last_chunk_was_not_found_404 = false;
            }

            ctx.live_file.write("");
            append_debug(
                &ctx.state,
                &ctx.viewers,
                &format!("\r\n[tool {name}] {title}\r\n"),
            );
        }

        "tool_call_update" => {
            let name = update["name"].as_str().unwrap_or("tool");
            let status = update["status"].as_str().unwrap_or("");
            {
                let mut guard = lock(&ctx.state);
                guard.last_chunk_was_not_found_404 = false;
            }

            if matches!(status, "completed" | "failed") {
                append_debug(
                    &ctx.state,
                    &ctx.viewers,
                    &format!("[tool {name}: {status}]\r\n"),
                );
            }
        }
        _ => {}
    }
}

enum PromptOutcome {
    Report(AgentState),
    RetryNotFound { retry_gen: u64 },
}

fn handle_prompt_response(id: u64, msg: &Value, ctx: &PromptRetryCtx) {
    let outcome = {
        let mut guard = lock(&ctx.state);
        if guard.active_prompt_id != Some(id) {
            return;
        }
        let saw_not_found_chunk = std::mem::take(&mut guard.last_chunk_was_not_found_404);
        guard.active_prompt_id = None;
        guard.pending = None;
        guard.live_thinking.clear();
        guard.live_text.clear();
        classify_prompt_outcome(&mut guard, msg, saw_not_found_chunk)
    };

    ctx.live_file.write("");
    match outcome {
        PromptOutcome::Report(report) => {
            append_debug(
                &ctx.state,
                &ctx.viewers,
                &format!("\r\n[turn {}]\r\n", report.as_sql()),
            );
            store_host_state(&ctx.store_ctx, &report);
        }
        PromptOutcome::RetryNotFound { retry_gen } => {
            schedule_not_found_retry(ctx.clone(), retry_gen);
        }
    }
}

fn classify_prompt_outcome(
    guard: &mut AcpState,
    msg: &Value,
    saw_not_found_chunk: bool,
) -> PromptOutcome {
    if let Some(err) = msg.get("error") {
        let text = error_text(err);
        if is_not_found_404_error(&text) && !guard.retried_not_found {
            return reserve_not_found_retry(guard);
        }
        guard.agent_state = AgentState::Failed(Some(text.clone()));
        return PromptOutcome::Report(AgentState::Failed(Some(text)));
    }
    let stop = msg["result"]["stopReason"].as_str().unwrap_or("end_turn");
    if stop != "cancelled" && saw_not_found_chunk {
        if !guard.retried_not_found {
            return reserve_not_found_retry(guard);
        }
        let detail = AGY_NOT_FOUND_404_CHUNK.to_owned();
        guard.agent_state = AgentState::Failed(Some(detail.clone()));
        return PromptOutcome::Report(AgentState::Failed(Some(detail)));
    }
    guard.agent_state = AgentState::Idle;
    PromptOutcome::Report(AgentState::Done {
        reply: None,
        by_owner: stop == "cancelled",
    })
}

fn reserve_not_found_retry(guard: &mut AcpState) -> PromptOutcome {
    guard.retried_not_found = true;
    guard.retry_generation = guard.retry_generation.wrapping_add(1);
    guard.agent_state = AgentState::Working;
    PromptOutcome::RetryNotFound {
        retry_gen: guard.retry_generation,
    }
}

fn schedule_not_found_retry(ctx: PromptRetryCtx, retry_gen: u64) {
    let delay = (ctx.retry_delay)();
    append_debug(
        &ctx.state,
        &ctx.viewers,
        &format!(
            "\r\n[auto-retry 1/1 after AGY 404 NOT_FOUND in {}ms]\r\n",
            delay.as_millis()
        ),
    );

    std::thread::spawn(move || {
        std::thread::sleep(delay);
        {
            let guard = lock(&ctx.state);
            if guard.retry_generation != retry_gen || guard.active_prompt_id.is_some() {
                return;
            }
        }
        ctx.live_file.write("");
        // Write `Working` before `send_rpc` so a fast second 404 cannot store `Failed` first
        // and get overwritten by a late `Working` update.
        store_host_state(&ctx.store_ctx, &AgentState::Working);

        let failure = {
            let mut guard = lock(&ctx.state);
            if guard.retry_generation != retry_gen || guard.active_prompt_id.is_some() {
                return;
            }
            let id = ctx.next_id.fetch_add(1, Ordering::Relaxed);
            let req = prompt_request(id, &ctx.session_id, "continue");

            match send_rpc(&ctx.stdin, &req) {
                Ok(()) => {
                    guard.active_prompt_id = Some(id);
                    guard.agent_state = AgentState::Working;
                    guard.live_thinking.clear();
                    guard.live_text.clear();
                    guard.last_chunk_was_not_found_404 = false;
                    None
                }

                Err(error) => {
                    let detail = format!("agy 404 retry failed: {error}");
                    guard.agent_state = AgentState::Failed(Some(detail.clone()));
                    Some(AgentState::Failed(Some(detail)))
                }
            }
        };

        if let Some(report) = failure {
            append_debug(
                &ctx.state,
                &ctx.viewers,
                &format!("\r\n[turn {}]\r\n", report.as_sql()),
            );
            store_host_state(&ctx.store_ctx, &report);
            return;
        }

        if let Ok(now) = crate::cli::unix_now() {
            ctx.activity.store(now as u64, Ordering::Relaxed);
        }
        append_debug(&ctx.state, &ctx.viewers, "\r\n> continue\r\n");
    });
}

fn is_not_found_404_chunk(chunk: &str) -> bool {
    chunk.trim() == AGY_NOT_FOUND_404_CHUNK
}

fn is_not_found_404_error(text: &str) -> bool {
    text.contains(AGY_NOT_FOUND_404)
}

fn acp_mcp_servers(config: &AcpSpawnConfig, pane: &str) -> Vec<Value> {
    let Some(swarm_bin) = config.swarm_bin.as_deref() else {
        return Vec::new();
    };
    if config.agent.trim().is_empty() {
        return Vec::new();
    }

    // The host owns this pane. Never copy competing identities from the child environment.
    let home = std::path::Path::new(&config.root)
        .parent()
        .and_then(std::path::Path::to_str);

    let mut env_vars = Vec::new();
    for name in swarm::question::MCP_ENV_VARS {
        let value = match name {
            "SWARM_HOME" => home,
            "SWARM_SESSION_ID" => Some(config.session.as_str()),
            "SWARM_AGENT_ID" => Some(config.agent.as_str()),
            "SWARM_PTY_PANE" => Some(pane),
            _ => None,
        };
        if let Some(value) = value {
            env_vars.push(json!({ "name": name, "value": value }));
        }
    }

    vec![json!({
        "name": swarm::question::MCP_SERVER_NAME,
        "command": swarm_bin,
        "args": ["mcp"],
        "env": env_vars,
    })]
}

fn live_payload(guard: &AcpState) -> String {
    json!({
        "thinking": guard.live_thinking,
        "text": guard.live_text,
    })
    .to_string()
}
