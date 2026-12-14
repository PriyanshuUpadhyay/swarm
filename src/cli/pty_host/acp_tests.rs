//! Lifecycle test for the ACP child inside `swarm pty host`.

use super::*;
use serde_json::Value;
use std::time::{Duration, Instant};

/// Main-path test of ACP child lifecycle: handshake, live thought/text file writes,
/// `session/cancel` interrupt, structured `elicitation/create` prompt + write-in answer,
/// turn completion, and close.
#[test]
fn acp_child_streams_live_tokens_cancels_and_answers_elicitation() {
    let dir = std::env::temp_dir().join(format!("swarm-acp-test-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-agy.py");
    std::fs::write(
        &script,
        r#"import json, sys
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

active_prompt = None
for line in sys.stdin:
    m = json.loads(line)
    method = m.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": m["id"], "result": {"protocolVersion": 1}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": m["id"], "result": {"sessionId": "conv-test-123"}})
    elif method in ("session/set_model", "session/set_config_option", "session/close"):
        send({"jsonrpc": "2.0", "id": m["id"], "result": {}})
    elif method == "session/cancel":
        if active_prompt is not None:
            send({"jsonrpc": "2.0", "id": active_prompt, "result": {"stopReason": "cancelled"}})
            active_prompt = None
    elif method == "session/prompt":
        pid = m["id"]
        text = m["params"]["prompt"][0]["text"]
        if text == "stream":
            active_prompt = pid
            send({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": "conv-test-123",
                "update": {"sessionUpdate": "agent_thought_chunk", "content": {"type": "text", "text": "thinking step"}}
            }})
            send({"jsonrpc": "2.0", "method": "session/update", "params": {
                "sessionId": "conv-test-123",
                "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": "hello streamed"}}
            }})
        else:
            send({"jsonrpc": "2.0", "id": "q-1", "method": "elicitation/create", "params": {
                "sessionId": "conv-test-123",
                "requestedSchema": {
                    "type": "object",
                    "properties": {
                        "q1": {
                            "type": "string",
                            "title": "Pick one?",
                            "oneOf": [{"const": "1", "title": "Yes"}, {"const": "2", "title": "No"}]
                        },
                        "q1_other": {"type": "string", "title": "Other"}
                    }
                }
            }})
            reply = json.loads(sys.stdin.readline())
            answered = reply["result"]["content"].get("q1_other", "")
            send({"jsonrpc": "2.0", "id": pid, "result": {"stopReason": "end_turn", "echo": answered}})
"#,
    )
    .unwrap();

    let live_file = dir.join("orchestrator.live");
    let log_file = dir.join("acp.log");
    let session_file = dir.join("acp.session");
    let children = Children::default();
    let config = AcpSpawnConfig {
        cwd: dir.to_string_lossy().into_owned(),
        env: HashMap::new(),
        executable: "python3".into(),
        args: vec![script.to_string_lossy().into_owned()],
        model: Some("gemini-4-neon-high".into()),
        effort: None,
        mode: Some("accept-edits".into()),
        resume_id: None,
        initial_prompt: None,
        live_file: live_file.to_string_lossy().into_owned(),
        log_file: log_file.to_string_lossy().into_owned(),
        session_file: session_file.to_string_lossy().into_owned(),
        root: dir.to_string_lossy().into_owned(),
        session: "test".into(),
        agent: "orchestrator".into(),
        swarm_bin: None,
    };

    let sid = spawn("pty:test:1", config, children.clone(), 1).unwrap();
    assert_eq!(sid, "conv-test-123");
    assert_eq!(
        std::fs::read_to_string(&session_file).unwrap(),
        "conv-test-123"
    );

    // 1. Live streaming writes `{thinking, text}` to the `.live` file and `interrupt()` cancels cleanly.
    {
        let guard = lock(&children);
        let Some(Child::Acp(acp)) = guard.get(&1) else {
            panic!("expected AcpChild");
        };
        acp.send_prompt("stream").unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let text = std::fs::read_to_string(&live_file).unwrap_or_default();
        if let Ok(val) = serde_json::from_str::<Value>(&text)
            && val["thinking"] == "thinking step"
            && val["text"] == "hello streamed"
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "live file did not receive streamed thinking and text: {text:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    {
        let guard = lock(&children);
        let Some(Child::Acp(acp)) = guard.get(&1) else {
            panic!("expected AcpChild");
        };
        // A turn started after listing must still block a guarded write.
        assert!(!acp.ready_chair("test"));
        assert!(acp.submit("review", Some("test")).is_err());
        acp.interrupt().unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let status = {
            let guard = lock(&children);
            let Some(Child::Acp(acp)) = guard.get(&1) else {
                panic!("child disappeared");
            };
            acp.status()
        };
        if status.state == "idle" {
            break;
        }
        assert!(Instant::now() < deadline, "cancel did not return to idle");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(std::fs::read_to_string(&live_file).unwrap_or_default(), "");

    // 2. Elicitation surfaces as a structured Prompt with write-in support and answers cleanly.
    {
        let guard = lock(&children);
        let Some(Child::Acp(acp)) = guard.get(&1) else {
            panic!("expected AcpChild");
        };
        acp.submit("ask", Some("test")).unwrap();
    }
    let deadline = Instant::now() + Duration::from_secs(1);
    let prompt = loop {
        let status = {
            let guard = lock(&children);
            let Some(Child::Acp(acp)) = guard.get(&1) else {
                panic!("child disappeared");
            };
            acp.status()
        };
        if let Some(prompt) = status.prompt {
            assert_eq!(status.state, "blocked");
            assert_eq!(status.kind.as_deref(), Some("question"));
            break prompt;
        }
        assert!(
            Instant::now() < deadline,
            "elicitation prompt did not appear"
        );
        std::thread::sleep(Duration::from_millis(10));
    };
    assert_eq!(prompt.question, "Pick one?");
    assert_eq!(prompt.choices, ["Yes", "No"]);
    assert!(prompt.input);
    assert!(!prompt.screen);

    {
        let guard = lock(&children);
        let Some(Child::Acp(acp)) = guard.get(&1) else {
            panic!("expected AcpChild");
        };
        acp.answer(&prompt.id, None, Some("Custom answer")).unwrap();
    }

    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let status = {
            let guard = lock(&children);
            let Some(Child::Acp(acp)) = guard.get(&1) else {
                panic!("child disappeared");
            };
            acp.status()
        };
        if status.state == "idle" && status.prompt.is_none() {
            break;
        }
        assert!(Instant::now() < deadline, "turn did not settle to idle");
        std::thread::sleep(Duration::from_millis(10));
    }

    if let Some(Child::Acp(acp)) = lock(&children).remove(&1) {
        acp.close();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

fn python_acp_config(dir: &Path, script: &Path, seen_prompts: &Path) -> AcpSpawnConfig {
    AcpSpawnConfig {
        cwd: dir.to_string_lossy().into_owned(),
        env: HashMap::new(),
        executable: "python3".into(),
        args: vec![
            script.to_string_lossy().into_owned(),
            seen_prompts.to_string_lossy().into_owned(),
        ],
        model: None,
        effort: None,
        mode: None,
        resume_id: None,
        initial_prompt: None,
        live_file: dir.join("orchestrator.live").to_string_lossy().into_owned(),
        log_file: dir.join("acp.log").to_string_lossy().into_owned(),
        session_file: dir.join("acp.session").to_string_lossy().into_owned(),
        root: dir.to_string_lossy().into_owned(),
        session: String::new(),
        agent: String::new(),
        swarm_bin: None,
    }
}

fn with_acp<T>(children: &Children, id: u64, f: impl FnOnce(&AcpChild) -> T) -> T {
    let guard = lock(children);
    let Some(Child::Acp(acp)) = guard.get(&id) else {
        panic!("expected AcpChild {id}");
    };
    f(acp)
}

#[test]
fn acp_child_auto_retries_agy_404_once_and_marks_second_404_failed() {
    let dir = std::env::temp_dir().join(format!("swarm-acp-404-test-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-agy-404.py");
    let seen_prompts = dir.join("prompts.log");
    std::fs::write(
        &script,
        r#"import json, sys

seen_path = sys.argv[1]
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

def emit_text(text):
    send({"jsonrpc": "2.0", "method": "session/update", "params": {
        "sessionId": "conv-404",
        "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": text}}
    }})

err_chunk = "\n\u26a0 NOT_FOUND (code 404): Requested entity was not found.\n"
mode = ""
for line in sys.stdin:
    m = json.loads(line)
    method = m.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": m["id"], "result": {"protocolVersion": 1}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": m["id"], "result": {"sessionId": "conv-404"}})
    elif method in ("session/set_model", "session/set_config_option", "session/close"):
        send({"jsonrpc": "2.0", "id": m["id"], "result": {}})
    elif method == "session/prompt":
        pid = m["id"]
        text = m["params"]["prompt"][0]["text"]
        with open(seen_path, "a") as f:
            f.write(text + "\n")
        if text == "transient":
            mode = "transient"
            emit_text(err_chunk)
            send({"jsonrpc": "2.0", "id": pid, "result": {"stopReason": "end_turn"}})
        elif text == "rpc-error":
            mode = "rpc-error"
            send({"jsonrpc": "2.0", "id": pid, "error": {
                "code": -32000,
                "message": "NOT_FOUND (code 404): Requested entity was not found."
            }})
        elif text == "persist":
            mode = "persist"
            emit_text(err_chunk)
            send({"jsonrpc": "2.0", "id": pid, "result": {"stopReason": "end_turn"}})
        elif text == "continue" and mode in ("transient", "rpc-error"):
            emit_text("recovered cleanly")
            send({"jsonrpc": "2.0", "id": pid, "result": {"stopReason": "end_turn"}})
        elif text == "continue" and mode == "persist":
            emit_text(err_chunk)
            send({"jsonrpc": "2.0", "id": pid, "result": {"stopReason": "end_turn"}})
        elif text == "prose":
            emit_text("About ")
            emit_text(err_chunk)
            emit_text(" in prose.")
            send({"jsonrpc": "2.0", "id": pid, "result": {"stopReason": "end_turn"}})
"#,
    )
    .unwrap();

    let children = Children::default();
    let config = python_acp_config(&dir, &script, &seen_prompts);
    let sid = spawn_with_retry_delay("pty:test:404", config, children.clone(), 2, || {
        Duration::ZERO
    })
    .unwrap();
    assert_eq!(sid, "conv-404");

    // 1. Transient 404 chunk auto-retries once with "continue" and settles to idle.
    with_acp(&children, 2, |acp| acp.send_prompt("transient").unwrap());
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let seen = std::fs::read_to_string(&seen_prompts).unwrap_or_default();
        let status = with_acp(&children, 2, AcpChild::status);
        if seen.lines().collect::<Vec<_>>() == ["transient", "continue"] && status.state == "idle" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected transient 404 to auto-retry once with continue; seen={seen:?}, status={status:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // 2. Transient 404 returned as a JSON-RPC error also auto-retries once and recovers.
    with_acp(&children, 2, |acp| acp.send_prompt("rpc-error").unwrap());
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let seen = std::fs::read_to_string(&seen_prompts).unwrap_or_default();
        let status = with_acp(&children, 2, AcpChild::status);
        if seen.lines().collect::<Vec<_>>() == ["transient", "continue", "rpc-error", "continue"]
            && status.state == "idle"
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected JSON-RPC 404 error to auto-retry once; seen={seen:?}, status={status:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    // 3. Persistent 404 retries once, then stops and marks the turn as error.
    with_acp(&children, 2, |acp| acp.send_prompt("persist").unwrap());
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let status = with_acp(&children, 2, AcpChild::status);
        if status.state == "error" {
            assert!(
                status
                    .detail
                    .as_deref()
                    .is_some_and(|d| d.contains("NOT_FOUND (code 404)")),
                "unexpected failure detail: {:?}",
                status.detail
            );
            break;
        }
        assert!(
            Instant::now() < deadline,
            "expected persistent 404 to settle as error; status={status:?}"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let seen = std::fs::read_to_string(&seen_prompts).unwrap_or_default();
    assert_eq!(
        seen.lines().collect::<Vec<_>>(),
        [
            "transient",
            "continue",
            "rpc-error",
            "continue",
            "persist",
            "continue"
        ]
    );

    // 4. Prose that merely quotes the 404 string must not trigger a retry.
    with_acp(&children, 2, |acp| acp.send_prompt("prose").unwrap());
    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let status = with_acp(&children, 2, AcpChild::status);
        if status.state == "idle" {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "prose turn did not settle to idle"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
    let seen = std::fs::read_to_string(&seen_prompts).unwrap_or_default();
    assert_eq!(
        seen.lines().collect::<Vec<_>>(),
        [
            "transient",
            "continue",
            "rpc-error",
            "continue",
            "persist",
            "continue",
            "prose"
        ]
    );

    if let Some(Child::Acp(acp)) = lock(&children).remove(&2) {
        acp.close();
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn acp_child_interrupt_cancels_pending_404_retry_backoff() {
    let dir = std::env::temp_dir().join(format!("swarm-acp-404-cancel-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("fake-agy-cancel.py");
    let seen_prompts = dir.join("prompts.log");
    std::fs::write(
        &script,
        r#"import json, sys

seen_path = sys.argv[1]
def send(obj):
    sys.stdout.write(json.dumps(obj) + "\n")
    sys.stdout.flush()

err_chunk = "\n\u26a0 NOT_FOUND (code 404): Requested entity was not found.\n"
for line in sys.stdin:
    m = json.loads(line)
    method = m.get("method")
    if method == "initialize":
        send({"jsonrpc": "2.0", "id": m["id"], "result": {"protocolVersion": 1}})
    elif method == "session/new":
        send({"jsonrpc": "2.0", "id": m["id"], "result": {"sessionId": "conv-cancel"}})
    elif method in ("session/set_model", "session/set_config_option", "session/close"):
        send({"jsonrpc": "2.0", "id": m["id"], "result": {}})
    elif method == "session/prompt":
        pid = m["id"]
        text = m["params"]["prompt"][0]["text"]
        with open(seen_path, "a") as f:
            f.write(text + "\n")
        send({"jsonrpc": "2.0", "method": "session/update", "params": {
            "sessionId": "conv-cancel",
            "update": {"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": err_chunk}}
        }})
        send({"jsonrpc": "2.0", "id": pid, "result": {"stopReason": "end_turn"}})
"#,
    )
    .unwrap();

    let children = Children::default();
    let mut config = python_acp_config(&dir, &script, &seen_prompts);
    config.session = "test".into();
    config.agent = "orchestrator".into();
    // Long backoff guarantees `interrupt()` lands during the backoff window without timing flakes.
    let sid = spawn_with_retry_delay("pty:test:cancel", config, children.clone(), 3, || {
        Duration::from_secs(10)
    })
    .unwrap();
    assert_eq!(sid, "conv-cancel");

    with_acp(&children, 3, |acp| acp.send_prompt("drop").unwrap());

    let deadline = Instant::now() + Duration::from_secs(1);
    loop {
        let waiting_for_retry = with_acp(&children, 3, |acp| {
            let st = lock(&acp.state);
            st.retried_not_found && st.active_prompt_id.is_none()
        });
        if waiting_for_retry {
            break;
        }
        assert!(Instant::now() < deadline, "did not enter retry backoff");
        std::thread::sleep(Duration::from_millis(5));
    }

    let ready_during_retry = with_acp(&children, 3, |acp| acp.ready_chair("test"));
    with_acp(&children, 3, |acp| {
        assert!(acp.submit("review", Some("test")).is_err());
        acp.interrupt().unwrap();
        assert_eq!(acp.status().state, "idle");
        assert!(acp.ready_chair("test"));
    });

    let seen = std::fs::read_to_string(&seen_prompts).unwrap_or_default();
    assert_eq!(seen.lines().collect::<Vec<_>>(), ["drop"]);

    if let Some(Child::Acp(acp)) = lock(&children).remove(&3) {
        acp.close();
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!ready_during_retry);
}
