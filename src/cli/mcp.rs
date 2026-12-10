//! Swarm's stdio MCP server (`swarm mcp`) and blocking question CLI (`swarm ask`) for the
//! unified `ask_user_question` tool across AGY, Claude, Codex, and Pi.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::{CliResult, env_var, valid_session_id};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use swarm::agent_state::{AgentState, WaitKind};
use swarm::paths::root_dir;
use swarm::question::{
    MCP_SERVER_NAME, QuestionAnswer, QuestionItem, QuestionPoll, TOOL_NAME, add_request,
    format_answers_json, mcp_tool_definition, parse_questions_args, poll_request, remove_request,
};

const POLL_INTERVAL: Duration = Duration::from_millis(50);

struct RemoveOnDrop {
    root: PathBuf,
    session: String,
    id: String,
}

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        let _ = remove_request(&self.root, &self.session, &self.id);
    }
}

enum AskOutcome {
    Answered(Vec<QuestionAnswer>),
    Cancelled,
}

/// Read `(session, agent)` from the pane environment without touching the database.
fn env_identity() -> Option<(String, String)> {
    let session = env_var("SWARM_SESSION_ID").ok()?;
    valid_session_id(&session).ok()?;
    let agent = env_var("SWARM_AGENT_ID").ok()?;
    Some((session, agent))
}

fn parent_exited(initial_ppid: Option<libc::pid_t>) -> bool {
    let Some(expected) = initial_ppid else {
        return false;
    };
    // SAFETY: `getppid()` is always safe and returns the current parent PID (1 once reparented).
    unsafe { libc::getppid() != expected }
}

/// File a question request, mark the agent waiting on a question, and poll until the owner
/// answers, cancels, the cancel flag fires, or the watched parent process exits.
fn ask_owner_blocking(
    root: &Path,
    session: &str,
    agent: &str,
    questions: Vec<QuestionItem>,
    cancelled: &AtomicBool,
    watch_ppid: Option<libc::pid_t>,
) -> Result<AskOutcome, Box<dyn std::error::Error>> {
    let id = add_request(root, session, agent, std::process::id(), questions)?;
    let _cleanup = RemoveOnDrop {
        root: root.to_path_buf(),
        session: session.to_owned(),
        id: id.clone(),
    };

    super::hooks::store_host_state(
        root,
        session,
        agent,
        &AgentState::waiting(Some(WaitKind::Question)),
    );

    let outcome = loop {
        if cancelled.load(Ordering::Relaxed) || parent_exited(watch_ppid) {
            break AskOutcome::Cancelled;
        }
        match poll_request(root, session, &id)? {
            QuestionPoll::Waiting => std::thread::sleep(POLL_INTERVAL),
            QuestionPoll::Answered(answers) => break AskOutcome::Answered(answers),
            QuestionPoll::Cancelled => break AskOutcome::Cancelled,
        }
    };

    super::hooks::store_host_state(root, session, agent, &AgentState::Working);
    Ok(outcome)
}

/// `swarm ask`: read `ask_user_question` arguments JSON on stdin, wait for the owner in Swarm's
/// UI, and print the JSON answers payload (or `{"cancelled":true}`) on stdout.
pub(crate) fn ask_cli() -> CliResult {
    let root = root_dir()?;
    let (session, agent) =
        env_identity().ok_or("swarm ask: SWARM_SESSION_ID and SWARM_AGENT_ID must be set")?;

    let raw = std::io::read_to_string(std::io::stdin())?;
    let args: Value =
        serde_json::from_str(&raw).map_err(|error| format!("swarm ask: invalid JSON: {error}"))?;
    let questions = parse_questions_args(&args)?;

    let cancelled = AtomicBool::new(false);
    // SAFETY: `getppid()` is always safe; monitoring it ends the poll if the caller (e.g. Pi) dies.
    let ppid = unsafe { libc::getppid() };
    let outcome = ask_owner_blocking(
        &root,
        &session,
        &agent,
        questions.clone(),
        &cancelled,
        Some(ppid),
    )?;

    let payload = match outcome {
        AskOutcome::Answered(answers) => format_answers_json(&questions, &answers),
        AskOutcome::Cancelled => json!({ "cancelled": true }),
    };

    println!("{payload}");
    Ok(())
}

/// `swarm mcp`: stdio JSON-RPC 2.0 MCP server exposing `ask_user_question` when running inside a
/// Swarm session (`SWARM_SESSION_ID` + `SWARM_AGENT_ID` set).
pub(crate) fn mcp_server() -> CliResult {
    let root = root_dir()?;
    let stdin = std::io::stdin().lock();
    let stdout = Arc::new(Mutex::new(std::io::stdout()));
    run_mcp_io(stdin, stdout, root, env_identity())
}

fn write_json_line<W: Write>(out: &Arc<Mutex<W>>, value: &Value) {
    if let Ok(mut guard) = out.lock() {
        let _ = writeln!(guard, "{value}");
        let _ = guard.flush();
    }
}

fn id_key(id: &Value) -> String {
    id.to_string()
}

type PendingMap = Arc<Mutex<HashMap<String, Arc<AtomicBool>>>>;

fn handle_initialize<W: Write>(stdout: &Arc<Mutex<W>>, id: &Value, params: &Value) {
    let protocol = params
        .get("protocolVersion")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or("2025-03-26");

    write_json_line(
        stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": protocol,
                "capabilities": { "tools": { "listChanged": false } },
                "serverInfo": {
                    "name": MCP_SERVER_NAME,
                    "version": env!("CARGO_PKG_VERSION"),
                },
            },
        }),
    );
}

fn handle_tools_list<W: Write>(
    stdout: &Arc<Mutex<W>>,
    id: &Value,
    identity: Option<&(String, String)>,
) {
    let tools = if identity.is_some() {
        vec![mcp_tool_definition()]
    } else {
        Vec::new()
    };

    write_json_line(
        stdout,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": { "tools": tools },
        }),
    );
}

fn handle_tools_call<W: Write + Send + 'static>(
    stdout: &Arc<Mutex<W>>,
    id: Value,
    params: &Value,
    root: &Path,
    identity: Option<&(String, String)>,
    pending: &PendingMap,
) -> Option<std::thread::JoinHandle<()>> {
    let name = params.get("name").and_then(Value::as_str).unwrap_or("");
    if name != TOOL_NAME {
        write_json_line(
            stdout,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "error": { "code": -32602, "message": format!("unknown tool {name:?}") },
            }),
        );
        return None;
    }

    let Some((session, agent)) = identity.cloned() else {
        write_json_line(
            stdout,
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{
                        "type": "text",
                        "text": "swarm mcp: ask_user_question is only available inside a Swarm session",
                    }],
                    "isError": true,
                },
            }),
        );
        return None;
    };

    let args = params.get("arguments").cloned().unwrap_or(Value::Null);
    let questions = match parse_questions_args(&args) {
        Ok(items) => items,
        Err(message) => {
            write_json_line(
                stdout,
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": message }],
                        "isError": true,
                    },
                }),
            );
            return None;
        }
    };

    let flag = Arc::new(AtomicBool::new(false));
    let key = id_key(&id);
    if let Ok(mut map) = pending.lock() {
        map.insert(key.clone(), Arc::clone(&flag));
    }

    let out = Arc::clone(stdout);
    let pending_done = Arc::clone(pending);
    let root_owned = root.to_path_buf();

    Some(std::thread::spawn(move || {
        let reply = match ask_owner_blocking(
            &root_owned,
            &session,
            &agent,
            questions.clone(),
            &flag,
            None,
        ) {
            Ok(AskOutcome::Answered(answers)) => {
                let text = format_answers_json(&questions, &answers).to_string();
                json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "result": {
                        "content": [{ "type": "text", "text": text }],
                        "isError": false,
                    },
                })
            }
            Ok(AskOutcome::Cancelled) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": "The owner cancelled the question." }],
                    "isError": true,
                },
            }),
            Err(error) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": {
                    "content": [{ "type": "text", "text": format!("swarm mcp: {error}") }],
                    "isError": true,
                },
            }),
        };

        if let Ok(mut map) = pending_done.lock() {
            map.remove(&key);
        }
        write_json_line(&out, &reply);
    }))
}

fn run_mcp_io<R: BufRead, W: Write + Send + 'static>(
    mut reader: R,
    stdout: Arc<Mutex<W>>,
    root: PathBuf,
    identity: Option<(String, String)>,
) -> CliResult {
    let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
    let mut workers = Vec::new();
    let mut line = String::new();

    loop {
        line.clear();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            break;
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        let Ok(msg) = serde_json::from_str::<Value>(trimmed) else {
            continue;
        };
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            continue;
        };
        let id = msg.get("id").cloned();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        match method {
            "initialize" => {
                if let Some(id) = id {
                    handle_initialize(&stdout, &id, &params);
                }
            }
            "notifications/initialized" => {}
            "ping" => {
                if let Some(id) = id {
                    write_json_line(
                        &stdout,
                        &json!({ "jsonrpc": "2.0", "id": id, "result": {} }),
                    );
                }
            }
            "tools/list" => {
                if let Some(id) = id {
                    handle_tools_list(&stdout, &id, identity.as_ref());
                }
            }
            "tools/call" => {
                if let Some(id) = id
                    && let Some(handle) =
                        handle_tools_call(&stdout, id, &params, &root, identity.as_ref(), &pending)
                {
                    workers.push(handle);
                }
            }
            "notifications/cancelled" => {
                if let Some(req_id) = params.get("requestId")
                    && let Ok(map) = pending.lock()
                    && let Some(flag) = map.get(&id_key(req_id))
                {
                    flag.store(true, Ordering::Relaxed);
                }
            }
            _ => {
                if let Some(id) = id {
                    write_json_line(
                        &stdout,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": format!("method not found: {method}") },
                        }),
                    );
                }
            }
        }
    }

    // Cancel any open questions when the MCP host closes stdin and join their worker threads so
    // `RemoveOnDrop` always finishes before exit.
    if let Ok(map) = pending.lock() {
        for flag in map.values() {
            flag.store(true, Ordering::Relaxed);
        }
    }
    for handle in workers {
        let _ = handle.join();
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_initialize_and_tools_list_return_valid_protocol_shapes() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/list"}"#,
            "\n",
        );

        let out = Arc::new(Mutex::new(Vec::<u8>::new()));
        let session = uuid::Uuid::now_v7().to_string();
        let root = std::env::temp_dir().join(format!("swarm-mcp-test-{}", uuid::Uuid::now_v7()));

        run_mcp_io(
            std::io::Cursor::new(input.as_bytes()),
            Arc::clone(&out),
            root,
            Some((session, "orchestrator".into())),
        )
        .unwrap();

        let text = String::from_utf8(out.lock().unwrap().clone()).unwrap();
        let lines: Vec<Value> = text
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();

        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["id"], 1);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], MCP_SERVER_NAME);
        assert_eq!(lines[1]["id"], 2);
        assert_eq!(lines[1]["result"]["tools"][0]["name"], TOOL_NAME);
    }

    #[test]
    fn mcp_tools_call_roundtrips_multi_question_batch_in_process() {
        let root = std::env::temp_dir().join(format!("swarm-mcp-rt-{}", uuid::Uuid::now_v7()));
        let session = uuid::Uuid::now_v7().to_string();
        let agent = "orchestrator".to_owned();

        let call = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": TOOL_NAME,
                "arguments": {
                    "questions": [
                        {
                            "question": "Which provider?",
                            "header": "Scope",
                            "options": [{"label": "All CLIs"}, {"label": "AGY only"}]
                        },
                        {
                            "question": "Pick features",
                            "multi_select": true,
                            "options": [{"label": "Tabs"}, {"label": "Typing"}]
                        },
                        { "question": "Any note?" }
                    ]
                }
            }
        });

        let out = Arc::new(Mutex::new(Vec::<u8>::new()));
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let handle = handle_tools_call(
            &out,
            call["id"].clone(),
            &call["params"],
            &root,
            Some(&(session.clone(), agent.clone())),
            &pending,
        )
        .unwrap();

        let req_id = loop {
            if let Ok(map) = swarm::question::active_by_agent(&root, &session)
                && let Some(req) = map.get(&agent)
            {
                assert_eq!(req.questions.len(), 3);
                break req.id.clone();
            }
            std::thread::yield_now();
        };

        let batch = swarm::question::QuestionBatchAnswer {
            answers: vec![
                QuestionAnswer {
                    selected: vec!["All CLIs".into()],
                    text: String::new(),
                },
                QuestionAnswer {
                    selected: vec!["Tabs".into(), "Typing".into()],
                    text: "fast".into(),
                },
                QuestionAnswer {
                    selected: Vec::new(),
                    text: "ship it".into(),
                },
            ],
        };
        swarm::question::answer_request(&root, &session, &agent, &req_id, &batch).unwrap();

        handle.join().unwrap();

        let text = String::from_utf8(out.lock().unwrap().clone()).unwrap();
        let resp: Value = serde_json::from_str(text.trim()).unwrap();
        assert_eq!(resp["id"], 3);
        assert_eq!(resp["result"]["isError"], false);

        let body: Value =
            serde_json::from_str(resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
        assert_eq!(body["answers"][0]["answer"], "All CLIs");
        assert_eq!(body["answers"][1]["answer"], "Tabs, Typing — fast");
        assert_eq!(body["answers"][2]["answer"], "ship it");

        let _ = std::fs::remove_dir_all(&root);
    }
}
