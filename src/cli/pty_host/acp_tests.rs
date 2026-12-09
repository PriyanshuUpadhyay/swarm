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
        session: String::new(),
        agent: String::new(),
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
        acp.send_prompt("ask").unwrap();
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
