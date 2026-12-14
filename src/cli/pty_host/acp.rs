//! ACP-backed AGY child inside `swarm pty host` (ADR 0184).
//!
//! Runs `agy acp` over JSON-RPC stdio, streams output to `runs/<session>/<agent>.live`,
//! and tracks turn state and pending dialogs.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::acp_prompt::PendingDialog;
use super::acp_rpc::{read_loop, run_handshake};
use super::attach::{Viewers, show};
use super::{Child, Children, lock};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use swarm::agent_state::{AgentState, WaitKind};
use swarm::paths::write_atomic;
use swarm::screen::Prompt;

/// Outbound JSON-RPC messages queued to `agy acp`'s stdin.
const STDIN_QUEUE: usize = 64;
/// Bounded debug log kept for `Cmd+J` attach snapshots.
const DEBUG_LOG_BYTES: usize = 64 * 1024;
/// Max queued chunks per debug viewer.
const VIEW_QUEUE: usize = 256;
/// Base backoff before auto-retrying a transient AGY 404 NOT_FOUND once.
const NOT_FOUND_RETRY_BASE_MS: u64 = 2_000;
/// Upper bound of jitter added to the 404 auto-retry backoff (2-3 s total).
const NOT_FOUND_RETRY_JITTER_MS: u64 = 1_000;

fn default_not_found_retry_delay() -> Duration {
    let jitter = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| {
            u64::from(d.subsec_nanos()) % NOT_FOUND_RETRY_JITTER_MS
        });
    Duration::from_millis(NOT_FOUND_RETRY_BASE_MS + jitter)
}

static NEXT_VIEWER: AtomicU64 = AtomicU64::new(1);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AcpSpawnConfig {
    pub(crate) cwd: String,
    pub(crate) env: HashMap<String, String>,
    pub(crate) executable: String,
    pub(crate) args: Vec<String>,
    pub(crate) model: Option<String>,
    pub(crate) effort: Option<String>,
    pub(crate) mode: Option<String>,
    pub(crate) resume_id: Option<String>,
    pub(crate) initial_prompt: Option<String>,
    pub(crate) live_file: String,
    pub(crate) log_file: String,
    pub(crate) session_file: String,
    pub(crate) root: String,
    pub(crate) session: String,
    pub(crate) agent: String,
    /// Path to this build's `swarm` binary for the session-scoped `swarm mcp` server.
    #[serde(default)]
    pub(crate) swarm_bin: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct AcpWireStatus {
    pub(crate) state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) detail: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) prompt: Option<Prompt>,
}

impl AcpWireStatus {
    pub(crate) fn into_parts(self) -> Option<(AgentState, Option<Prompt>)> {
        let state = match self.state.as_str() {
            "idle" => AgentState::Idle,
            other => {
                let kind = self.kind.as_deref().and_then(WaitKind::parse);
                AgentState::from_sql(other, kind, self.detail)?
            }
        };
        Some((state, self.prompt))
    }
}

pub(super) struct AcpChild {
    pid: libc::pid_t,
    stdin: SyncSender<String>,
    state: Arc<Mutex<AcpState>>,
    pub(super) activity: Arc<AtomicU64>,
    viewers: Viewers,
    session_id: String,
    next_id: Arc<AtomicU64>,
    live_file: Arc<LiveFile>,
    store_ctx: StoreCtx,
}

#[derive(Clone)]
pub(super) struct PromptRetryCtx {
    pub(super) stdin: SyncSender<String>,
    pub(super) state: Arc<Mutex<AcpState>>,
    pub(super) activity: Arc<AtomicU64>,
    pub(super) viewers: Viewers,
    pub(super) session_id: String,
    pub(super) next_id: Arc<AtomicU64>,
    pub(super) live_file: Arc<LiveFile>,
    pub(super) store_ctx: StoreCtx,
    pub(super) retry_delay: fn() -> Duration,
}

#[derive(Clone)]
pub(super) struct StoreCtx {
    root: PathBuf,
    session: String,
    agent: String,
    pane: String,
}

/// A replacement handshake alone does not own the live file. Claim it on the first prompt,
/// then serialize close with any last write from the reader or a delayed retry.
pub(super) struct LiveFile {
    path: PathBuf,
    active: Mutex<bool>,
}

impl LiveFile {
    pub(super) fn write(&self, content: &str) {
        let active = lock(&self.active);
        if *active {
            let _ = write_atomic(&self.path, content);
        }
    }

    fn close(&self) {
        let mut active = lock(&self.active);
        if *active {
            *active = false;
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

pub(super) struct AcpState {
    pub(super) agent_state: AgentState,
    pub(super) active_prompt_id: Option<u64>,
    pub(super) pending: Option<PendingDialog>,
    pub(super) live_thinking: String,
    pub(super) live_text: String,
    /// Set only when the latest `agent_message_chunk` in the active turn is AGY's standalone
    /// 404 NOT_FOUND notification; cleared by any subsequent stream update or new prompt.
    pub(super) last_chunk_was_not_found_404: bool,
    /// Enforces at most one automatic `"continue"` retry per user turn (reset on `send_prompt`).
    pub(super) retried_not_found: bool,
    /// Monotonic counter bumped on new prompts, interrupts, close, or child exit so a sleeping
    /// retry timer cannot fire after its turn was superseded.
    pub(super) retry_generation: u64,
    debug_log: VecDeque<u8>,
}

impl Default for AcpState {
    fn default() -> Self {
        Self {
            agent_state: AgentState::Idle,
            active_prompt_id: None,
            pending: None,
            live_thinking: String::new(),
            live_text: String::new(),
            last_chunk_was_not_found_404: false,
            retried_not_found: false,
            retry_generation: 0,
            debug_log: VecDeque::new(),
        }
    }
}

pub(super) fn spawn(
    pane: &str,
    config: AcpSpawnConfig,
    children: Children,
    n: u64,
) -> Result<String, Box<dyn std::error::Error>> {
    spawn_with_retry_delay(pane, config, children, n, default_not_found_retry_delay)
}

pub(super) fn spawn_with_retry_delay(
    pane: &str,
    config: AcpSpawnConfig,
    children: Children,
    n: u64,
    retry_delay: fn() -> Duration,
) -> Result<String, Box<dyn std::error::Error>> {
    let log_path = PathBuf::from(&config.log_file);
    if let Some(parent) = log_path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let stderr_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)?;

    let mut command = Command::new(&config.executable);
    command
        .args(&config.args)
        .current_dir(&config.cwd)
        .env_remove("TMUX")
        .env_remove("TMUX_PANE")
        .env_remove("SWARM_PTY_HOST")
        .envs(&config.env)
        .env("SWARM_PTY_PANE", pane);

    if config.swarm_bin.is_some() && !config.agent.trim().is_empty() {
        command.env(
            swarm::question::QUESTION_MCP_ENV,
            swarm::question::QUESTION_MCP_ENABLED,
        );
    }

    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(stderr_file);

    let mut child = command.spawn()?;
    let pid = child.id() as libc::pid_t;
    let mut child_stdin = child.stdin.take().ok_or("agy acp: missing stdin")?;
    let child_stdout = child.stdout.take().ok_or("agy acp: missing stdout")?;

    let (stdin_tx, stdin_rx) = mpsc::sync_channel::<String>(STDIN_QUEUE);
    std::thread::spawn(move || {
        for line in stdin_rx {
            if writeln!(child_stdin, "{line}").is_err() || child_stdin.flush().is_err() {
                break;
            }
        }
    });

    let (line_tx, line_rx) = mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in BufReader::new(child_stdout).lines() {
            match line {
                Ok(line) => {
                    if line_tx.send(line).is_err() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
    });

    let handshake = run_handshake(&stdin_tx, &line_rx, &config, pane);
    let session_id = match handshake {
        Ok(id) => id,
        Err(error) => {
            terminate_pid(pid);
            let _ = child.wait();
            return Err(error.into());
        }
    };

    if !config.session_file.is_empty() {
        let _ = write_atomic(Path::new(&config.session_file), &session_id);
    }

    let live_file = PathBuf::from(&config.live_file);
    if let Some(parent) = live_file.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let live_file = Arc::new(LiveFile {
        path: live_file,
        active: Mutex::new(false),
    });

    let activity = Arc::new(AtomicU64::new(
        crate::cli::unix_now().map_or(0, |now| now as u64),
    ));
    let viewers = Viewers::new(Mutex::new(Some(Vec::new())));
    let state = Arc::new(Mutex::new(AcpState::default()));
    let store_ctx = StoreCtx {
        root: PathBuf::from(&config.root),
        session: config.session.clone(),
        agent: config.agent.clone(),
        pane: pane.to_owned(),
    };

    let header = format!(
        "AGY ACP session {session_id}\r\nRun `agy -r {session_id}` in a shell for the TUI.\r\n\r\n"
    );
    append_debug(&state, &viewers, &header);

    let next_id = Arc::new(AtomicU64::new(100));
    let acp = AcpChild {
        pid,
        stdin: stdin_tx.clone(),
        state: state.clone(),
        activity: activity.clone(),
        viewers: viewers.clone(),
        session_id: session_id.clone(),
        next_id: next_id.clone(),
        live_file: live_file.clone(),
        store_ctx: store_ctx.clone(),
    };
    let retry_ctx = PromptRetryCtx {
        stdin: stdin_tx,
        state: state.clone(),
        activity,
        viewers: viewers.clone(),
        session_id: session_id.clone(),
        next_id,
        live_file: live_file.clone(),
        store_ctx: store_ctx.clone(),
        retry_delay,
    };

    if let Some(prompt) = config
        .initial_prompt
        .as_deref()
        .filter(|s| !s.trim().is_empty())
    {
        let _ = acp.send_prompt(prompt);
    }

    lock(&children).insert(n, Child::Acp(acp));

    std::thread::spawn(move || {
        read_loop(line_rx, &retry_ctx);
        {
            let mut guard = lock(&state);
            guard.retry_generation = guard.retry_generation.wrapping_add(1);
        }
        lock(&viewers).take();

        // Explicit close already removed the child and its live file. A replacement may
        // now own the same worker id and file, so only a spontaneous exit clears them.
        let removed = {
            let mut children = lock(&children);
            let removed = children.remove(&n).is_some();
            if removed {
                live_file.close();
            }
            removed
        };

        let _ = child.wait();
        if removed {
            clear_exited_pane(&store_ctx);
        }
    });

    Ok(session_id)
}

impl AcpChild {
    pub(super) fn send_prompt(&self, text: &str) -> Result<(), String> {
        self.submit(text, None)
    }

    pub(super) fn submit(&self, text: &str, flow_session: Option<&str>) -> Result<(), String> {
        {
            let mut guard = lock(&self.state);
            if flow_session.is_some_and(|id| !self.idle_chair(id, &guard)) {
                return Err("swarm: the ACP chair is not idle".into());
            }

            let id = self.next_id.fetch_add(1, Ordering::Relaxed);
            let req = prompt_request(id, &self.session_id, text);
            send_rpc(&self.stdin, &req)?;
            *lock(&self.live_file.active) = true;
            self.live_file.write("");
            store_host_state(&self.store_ctx, &AgentState::Working);

            guard.retried_not_found = false;
            guard.last_chunk_was_not_found_404 = false;
            guard.retry_generation = guard.retry_generation.wrapping_add(1);
            guard.active_prompt_id = Some(id);
            guard.agent_state = AgentState::Working;
            guard.live_thinking.clear();
            guard.live_text.clear();
        }

        if let Ok(now) = crate::cli::unix_now() {
            self.activity.store(now as u64, Ordering::Relaxed);
        }
        append_debug(
            &self.state,
            &self.viewers,
            &format!("\r\n> {}\r\n", text.replace('\n', "\r\n")),
        );
        Ok(())
    }

    pub(super) fn interrupt(&self) -> Result<(), String> {
        if !self.store_ctx.session.is_empty() && !self.store_ctx.agent.is_empty() {
            let _ = swarm::question::cancel_for_pane(
                &self.store_ctx.root,
                &self.store_ctx.session,
                &self.store_ctx.agent,
                &self.store_ctx.pane,
            );
        }

        let (cancel_reply, cancelled_pending_retry) = {
            let mut guard = lock(&self.state);
            guard.retry_generation = guard.retry_generation.wrapping_add(1);
            let pending_retry = guard.retried_not_found
                && guard.active_prompt_id.is_none()
                && matches!(guard.agent_state, AgentState::Working);
            // Suppress auto-retry if an interrupted turn still closes with `end_turn` + 404.
            guard.retried_not_found = true;
            if pending_retry {
                guard.agent_state = AgentState::Idle;
            }
            (
                guard.pending.take().map(|dialog| dialog.cancel_response()),
                pending_retry,
            )
        };
        if let Some(reply) = cancel_reply {
            let _ = send_rpc(&self.stdin, &reply);
        }
        if cancelled_pending_retry {
            let report = AgentState::Done {
                reply: None,
                by_owner: true,
            };
            append_debug(&self.state, &self.viewers, "\r\n[auto-retry cancelled]\r\n");
            store_host_state(&self.store_ctx, &report);
        }
        send_rpc(
            &self.stdin,
            &json!({
                "jsonrpc": "2.0",
                "method": "session/cancel",
                "params": { "sessionId": self.session_id },
            }),
        )
    }

    pub(super) fn ready_chair(&self, session: &str) -> bool {
        self.idle_chair(session, &lock(&self.state))
    }

    fn idle_chair(&self, session: &str, state: &AcpState) -> bool {
        self.store_ctx.session == session
            && self.store_ctx.agent == "orchestrator"
            && state.agent_state == AgentState::Idle
            && state.active_prompt_id.is_none()
            && state.pending.is_none()
    }

    pub(super) fn status(&self) -> AcpWireStatus {
        let guard = lock(&self.state);
        let prompt = guard.pending.as_ref().map(PendingDialog::to_prompt);
        let (state, kind, detail) = match &guard.agent_state {
            AgentState::Idle => ("idle".to_owned(), None, None),
            other @ (AgentState::Working
            | AgentState::Waiting { .. }
            | AgentState::Done { .. }
            | AgentState::Failed(_)) => (
                other.as_sql().to_owned(),
                other.kind().map(|k| k.as_str().to_owned()),
                other.detail().map(str::to_owned),
            ),
        };
        AcpWireStatus {
            state,
            kind,
            detail,
            prompt,
        }
    }

    pub(super) fn answer(
        &self,
        prompt_id: &str,
        choice: Option<usize>,
        text: Option<&str>,
    ) -> Result<(), String> {
        let reply = {
            let mut guard = lock(&self.state);
            let dialog = guard
                .pending
                .as_mut()
                .ok_or_else(|| "swarm: agent shows no question now".to_owned())?;
            let reply = dialog.apply_answer(prompt_id, choice, text)?;
            if reply.is_some() {
                guard.pending = None;
                guard.agent_state = AgentState::Working;
            }
            reply
        };

        // Always bump activity even on intermediate multi-question/multi-select steps so
        // `ListingCache` does not serve the stale previous step for up to `SCREEN_REUSE_S`.
        if let Ok(now) = crate::cli::unix_now() {
            self.activity.store(now as u64, Ordering::Relaxed);
        }

        if let Some(reply) = reply {
            send_rpc(&self.stdin, &reply)?;
            store_host_state(&self.store_ctx, &AgentState::Working);
        }

        Ok(())
    }

    pub(super) fn attach_handles(&self) -> (Arc<Mutex<AcpState>>, Viewers) {
        (self.state.clone(), self.viewers.clone())
    }

    pub(super) fn close(&self) {
        // A discarded handshake must not cancel another pane's owner question.
        let active = *lock(&self.live_file.active);
        if active {
            let _ = self.interrupt();
        }

        let _ = send_rpc(
            &self.stdin,
            &json!({
                "jsonrpc": "2.0",
                "id": self.next_id.fetch_add(1, Ordering::Relaxed),
                "method": "session/close",
                "params": { "sessionId": self.session_id },
            }),
        );
        self.live_file.close();
        terminate_pid(self.pid);
    }

    pub(super) fn pid(&self) -> libc::pid_t {
        self.pid
    }
}

pub(super) fn attach_stream(
    mut stream: UnixStream,
    state: Arc<Mutex<AcpState>>,
    viewers: Viewers,
) -> Result<(), String> {
    let mut out = stream.try_clone().map_err(|error| error.to_string())?;
    let id = NEXT_VIEWER.fetch_add(1, Ordering::Relaxed);
    let (queue, queued) = mpsc::sync_channel::<Vec<u8>>(VIEW_QUEUE);
    {
        let guard = lock(&state);
        let mut first = b"{\"ok\":true,\"out\":\"\"}\n".to_vec();
        let (a, b) = guard.debug_log.as_slices();
        first.extend_from_slice(a);
        first.extend_from_slice(b);
        queue.try_send(first).map_err(|error| error.to_string())?;
        lock(&viewers)
            .as_mut()
            .ok_or("swarm pty: the pane ended")?
            .push((id, queue));
    }
    std::thread::spawn(move || {
        for bytes in queued {
            if out.write_all(&bytes).is_err() {
                break;
            }
        }
        let _ = out.shutdown(std::net::Shutdown::Both);
    });
    let _ = stream.set_read_timeout(None);
    let mut chunk = [0; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    if let Some(viewers) = lock(&viewers).as_mut() {
        viewers.retain(|(viewer, _)| *viewer != id);
    }
    Ok(())
}

pub(super) fn prompt_request(id: u64, session_id: &str, text: &str) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "method": "session/prompt",
        "params": {
            "sessionId": session_id,
            "prompt": [{ "type": "text", "text": text }],
        },
    })
}

pub(super) fn send_rpc(stdin: &SyncSender<String>, value: &Value) -> Result<(), String> {
    stdin
        .try_send(value.to_string())
        .map_err(|_| "agy acp: stdin queue is full or closed".to_owned())
}

pub(super) fn error_text(err: &Value) -> String {
    err.get("message")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| err.to_string())
}

pub(super) fn append_debug(state: &Mutex<AcpState>, viewers: &Viewers, text: &str) {
    let bytes = text.as_bytes();
    {
        let mut guard = lock(state);
        guard.debug_log.extend(bytes);
        while guard.debug_log.len() > DEBUG_LOG_BYTES {
            guard.debug_log.pop_front();
        }
    }
    show(viewers, bytes);
}

mod store;
use store::clear_exited_pane;
pub(super) use store::store_host_state;

fn terminate_pid(pid: libc::pid_t) {
    if pid > 1 {
        // SAFETY: kill takes plain pid and signal numbers.
        unsafe {
            libc::kill(pid, libc::SIGTERM);
        }
    }
}

#[cfg(test)]
#[path = "acp_tests.rs"]
mod tests;
