//! Swarm stdio MCP server (`swarm mcp`) and blocking question CLI (`swarm ask`) for
//! `ask_user_question`. Works across AGY, Claude, Codex, and Pi via `swarm::question`.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use swarm::question::{
    QuestionBatchAnswer, QuestionItem, QuestionPoll, TOOL_NAME, add_request, format_answers_json,
    mcp_tool_definition, parse_questions_args, poll_request, remove_request,
};

const POLL_INTERVAL: Duration = Duration::from_millis(50);

enum AskOutcome {
    Answered(QuestionBatchAnswer),
    Cancelled,
}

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

fn store_question_state(root: &std::path::Path, session: &str, agent: &str, state: &AgentState) {
    let db = root.join("swarm.db");
    if !db.is_file() {
        return;
    }
    let Ok(now) = unix_now() else {
        return;
    };
    if let Ok(connection) = swarm::store::open(&db) {
        let _ = connection.busy_timeout(Duration::from_secs(1));
        let _ = store_state(&connection, session, agent, state, Source::Host, now);
    }
}

fn ask_owner_blocking(
    root: &std::path::Path,
    session: &str,
    agent: &str,
    questions: Vec<QuestionItem>,
    cancelled: &AtomicBool,
) -> Result<AskOutcome, String> {
    let id = add_request(root, session, agent, std::process::id(), questions)
        .map_err(|error| error.to_string())?;
    let _cleanup = RemoveOnDrop {
        root: root.to_path_buf(),
        session: session.to_owned(),
        id: id.clone(),
    };
    store_question_state(
        root,
        session,
        agent,
        &AgentState::waiting(Some(WaitKind::Question)),
    );
    loop {
        if cancelled.load(Ordering::Relaxed) {
            return Ok(AskOutcome::Cancelled);
        }
        match poll_request(root, session, &id).map_err(|error| error.to_string())? {
            QuestionPoll::Waiting => std::thread::sleep(POLL_INTERVAL),
            QuestionPoll::Answered(batch) => {
                store_question_state(root, session, agent, &AgentState::Working);
                return Ok(AskOutcome::Answered(batch));
            }
            QuestionPoll::Cancelled => return Ok(AskOutcome::Cancelled),
        }
    }
}

/// `swarm ask`: read question args JSON on stdin, wait for the owner in Swarm, print answer JSON.
/// Used by Pi's `ask_user_question` extension tool so Pi shares the exact same card and handoff.
pub(crate) fn ask_cli() -> CliResult {
    let session = valid_session_id(&session_id()?)?;
    let agent = env::var("SWARM_AGENT_ID")
        .ok()
        .filter(|id| !id.trim().is_empty())
        .ok_or("swarm ask: SWARM_AGENT_ID is not set")?;
    let root = swarm::paths::root_dir()?;
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw)?;
    let args: Value = serde_json::from_str(&raw)?;
    let questions = parse_questions_args(&args)?;
    let cancelled = AtomicBool::new(false);
    match ask_owner_blocking(&root, &session, &agent, questions.clone(), &cancelled)? {
        AskOutcome::Answered(batch) => {
            println!("{}", format_answers_json(&questions, &batch));
        }
        AskOutcome::Cancelled => {
            println!("{}", json!({ "cancelled": true }));
        }
    }
    Ok(())
}

/// `swarm mcp`: stdio MCP server exposing Swarm's `ask_user_question` tool.
pub(crate) fn mcp_server() -> CliResult {
    let stdin = std::io::stdin();
    let stdout = Arc::new(Mutex::new(std::io::stdout()));
    run_mcp_io(stdin.lock(), stdout)
}

fn write_json_line<W: Write>(out: &Mutex<W>, value: &Value) {
    if let Ok(mut guard) = out.lock() {
        let _ = writeln!(guard, "{value}");
        let _ = guard.flush();
    }
}

fn has_swarm_session() -> Option<(PathBuf, String, String)> {
    let session = env::var("SWARM_SESSION_ID").ok()?;
    let session = valid_session_id(&session).ok()?;
    let agent = env::var("SWARM_AGENT_ID")
        .ok()
        .filter(|id| !id.trim().is_empty())?;
    let root = swarm::paths::root_dir().ok()?;
    Some((root, session, agent))
}

fn run_mcp_io<R: BufRead, W: Write + Send + 'static>(reader: R, out: Arc<Mutex<W>>) -> CliResult {
    let active: Arc<Mutex<HashMap<String, Arc<AtomicBool>>>> = Arc::new(Mutex::new(HashMap::new()));
    let mut handles: Vec<std::thread::JoinHandle<()>> = Vec::new();

    for line in reader.lines() {
        let Ok(line) = line else {
            break;
        };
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
                    let version = params
                        .get("protocolVersion")
                        .and_then(Value::as_str)
                        .unwrap_or("2024-11-05");
                    write_json_line(
                        &out,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "protocolVersion": version,
                                "capabilities": { "tools": {} },
                                "serverInfo": {
                                    "name": "swarm",
                                    "version": env!("CARGO_PKG_VERSION"),
                                },
                            },
                        }),
                    );
                }
            }
            "notifications/initialized" => {}
            "notifications/cancelled" => {
                if let Some(req_id) = params.get("requestId") {
                    let key = req_id.to_string();
                    if let Ok(guard) = active.lock()
                        && let Some(flag) = guard.get(&key)
                    {
                        flag.store(true, Ordering::Relaxed);
                    }
                }
            }
            "ping" => {
                if let Some(id) = id {
                    write_json_line(&out, &json!({ "jsonrpc": "2.0", "id": id, "result": {} }));
                }
            }
            "tools/list" => {
                if let Some(id) = id {
                    let tools = if has_swarm_session().is_some() {
                        vec![mcp_tool_definition()]
                    } else {
                        Vec::new()
                    };
                    write_json_line(
                        &out,
                        &json!({ "jsonrpc": "2.0", "id": id, "result": { "tools": tools } }),
                    );
                }
            }
            "tools/call" => {
                let Some(id) = id else {
                    continue;
                };
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                if name != TOOL_NAME {
                    write_json_line(
                        &out,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32602, "message": format!("unknown tool {name:?}") },
                        }),
                    );
                    continue;
                }
                let Some((root, session, agent)) = has_swarm_session() else {
                    write_json_line(
                        &out,
                        &tool_result(
                            &id,
                            "ask_user_question is only available inside a Swarm session.",
                            true,
                        ),
                    );
                    continue;
                };
                let args = params.get("arguments").cloned().unwrap_or(Value::Null);
                let questions = match parse_questions_args(&args) {
                    Ok(questions) => questions,
                    Err(error) => {
                        write_json_line(&out, &tool_result(&id, &error, true));
                        continue;
                    }
                };
                let key = id.to_string();
                let cancel = Arc::new(AtomicBool::new(false));
                if let Ok(mut guard) = active.lock() {
                    guard.insert(key.clone(), cancel.clone());
                }
                let out_clone = out.clone();
                let active_clone = active.clone();
                handles.push(std::thread::spawn(move || {
                    let reply = match ask_owner_blocking(
                        &root,
                        &session,
                        &agent,
                        questions.clone(),
                        &cancel,
                    ) {
                        Ok(AskOutcome::Answered(batch)) => {
                            let text = format_answers_json(&questions, &batch);
                            tool_result(&id, &text, false)
                        }
                        Ok(AskOutcome::Cancelled) => {
                            tool_result(&id, "The owner cancelled the question.", true)
                        }
                        Err(error) => tool_result(&id, &error, true),
                    };
                    if let Ok(mut guard) = active_clone.lock() {
                        guard.remove(&key);
                    }
                    write_json_line(&out_clone, &reply);
                }));
            }
            other => {
                if let Some(id) = id {
                    write_json_line(
                        &out,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": { "code": -32601, "message": format!("method not found: {other}") },
                        }),
                    );
                }
            }
        }
    }

    // Cancel any open question when stdin closes so no stale request folder remains on disk.
    if let Ok(guard) = active.lock() {
        for flag in guard.values() {
            flag.store(true, Ordering::Relaxed);
        }
    }
    for handle in handles {
        let _ = handle.join();
    }
    Ok(())
}

fn tool_result(id: &Value, text: &str, is_error: bool) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": text }],
            "isError": is_error,
        },
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn mcp_initialize_and_tools_list_return_valid_protocol_shapes() {
        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}"#,
            "\n",
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            "\n",
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
            "\n",
        );
        let out = Arc::new(Mutex::new(Vec::<u8>::new()));
        run_mcp_io(Cursor::new(input), out.clone()).unwrap();
        let text = String::from_utf8(out.lock().unwrap().clone()).unwrap();
        let replies: Vec<Value> = text
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(replies.len(), 3);
        assert_eq!(replies[0]["id"], 1);
        assert_eq!(replies[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(replies[0]["result"]["serverInfo"]["name"], "swarm");
        assert_eq!(replies[1]["id"], 2);
        assert_eq!(replies[2]["id"], 3);
        assert!(replies[2]["result"]["tools"].is_array());
    }
}
