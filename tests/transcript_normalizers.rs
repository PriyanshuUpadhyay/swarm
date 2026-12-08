use serde_json::Value;
use swarm::view::transcript::source::{NativeFormat, SnapshotError};

mod common;

fn turns(format: NativeFormat, path: &str, log: &str) -> Vec<(String, String)> {
    let mut reader = common::reader(format, "chat", path);
    reader.push(log.as_bytes(), None).unwrap();
    reader
        .finish_native(None)
        .unwrap()
        .lines
        .into_iter()
        .flat_map(|line| line.events)
        .filter_map(|event| {
            let event: Value = serde_json::to_value(event).unwrap();
            let kind = event["type"].as_str().unwrap();
            matches!(kind, "user_message_chunk" | "agent_message_chunk")
                .then(|| (kind.to_owned(), event["text"].as_str().unwrap().to_owned()))
        })
        .collect()
}

#[test]
fn codex_normalizes_a_prompt_and_reply() {
    let log = concat!(
        r#"{"type":"response_item","payload":{"type":"message","id":"u1","role":"user","content":[{"type":"input_text","text":"List the files."}]}}"#,
        "\n",
        r#"{"type":"response_item","payload":{"type":"message","id":"a1","role":"assistant","content":[{"type":"output_text","text":"I will look."}]}}"#,
        "\n",
    );
    assert_eq!(
        turns(NativeFormat::Codex, "rollout.jsonl", log),
        [
            ("user_message_chunk".into(), "List the files.".into()),
            ("agent_message_chunk".into(), "I will look.".into()),
        ]
    );
}

#[test]
fn agy_normalizes_a_prompt_and_reply() {
    let log = concat!(
        r#"{"type":"USER_INPUT","status":"DONE","source":"USER_EXPLICIT","step_index":1,"created_at":"2026-11-05T10:00:01Z","content":"<USER_REQUEST>Read the file.</USER_REQUEST>"}"#,
        "\n",
        r#"{"type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","step_index":2,"created_at":"2026-11-05T10:00:02Z","content":"Reading it now."}"#,
        "\n",
    );
    assert_eq!(
        turns(NativeFormat::Agy, "chat.jsonl", log),
        [
            ("user_message_chunk".into(), "Read the file.".into()),
            ("agent_message_chunk".into(), "Reading it now.".into()),
        ]
    );
}

#[test]
fn agy_normalizes_hooks_questions_usage_grouping_and_edit_diffs() {
    let log = concat!(
        r#"{"type":"SYSTEM_MESSAGE","status":"DONE","source":"SYSTEM_SDK","step_index":1,"created_at":"2026-12-08T10:00:00Z","content":"The following is a <SYSTEM_MESSAGE> not actually sent by the user.\nThe following system message was injected by a PreInvocation hook:\n[agent-host: swarm-app]"}"#,
        "\n",
        r#"{"type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","step_index":2,"created_at":"2026-12-08T10:00:01Z","model":"gemini-4-neon-high","input_tokens":1000,"output_tokens":200,"cache_read_tokens":50000,"tool_calls":[{"name":"read_file","args":{"Path":"/work/a.rs","StartLine":1,"EndLine":20}},{"name":"edit_file","args":{"Path":"/work/a.rs","Target":"old","Replacement":"new"}},{"name":"ask_question","args":{"questions":[{"question":"Pick one?","options":["A","B"],"is_multi_select":false}]}}]}"#,
        "\n",
        r#"{"type":"GENERIC","status":"DONE","source":"MODEL","step_index":3,"created_at":"2026-12-08T10:00:02Z","content":"file contents"}"#,
        "\n",
        r#"{"type":"GENERIC","status":"DONE","source":"MODEL","step_index":4,"created_at":"2026-12-08T10:00:02Z","content":"Made 1 replacement"}"#,
        "\n",
        r#"{"type":"GENERIC","status":"DONE","source":"MODEL","step_index":5,"created_at":"2026-12-08T10:00:03Z","content":"A"}"#,
        "\n",
    );
    let mut reader = common::reader(NativeFormat::Agy, "agy-rich", "chat.jsonl");
    reader.push(log.as_bytes(), None).unwrap();
    let snap = reader.finish_native(None).unwrap();
    let events: Vec<serde_json::Value> = snap
        .lines
        .iter()
        .flat_map(|line| &line.events)
        .map(|event| serde_json::to_value(event).unwrap())
        .collect();
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "system_message" && e["kind"] == "injected")
    );
    assert!(events.iter().any(|e| e["type"] == "session_info"
        && e["kind"] == "model"
        && e["value"] == "gemini-4-neon-high"));
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "usage" && e["context_tokens"] == 51000)
    );
    assert!(events.iter().any(|e| e["type"] == "tool_call"
        && e["name"] == "read_file"
        && e["group"] == "read_search"));
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "tool_diff" && e["path"] == "/work/a.rs")
    );
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "elicitation" && e["questions"][0]["question"] == "Pick one?")
    );
    assert!(
        events
            .iter()
            .any(|e| e["type"] == "elicitation_result" && e["answers"][0]["answer"] == "A")
    );
}

#[test]
fn pi_normalizes_a_prompt_and_reply() {
    let log = concat!(
        r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-11-05T00:00:00.000Z","message":{"role":"user","content":[{"type":"text","text":"Read café.txt."}]}}"#,
        "\n",
        r#"{"type":"message","id":"a1","parentId":"u1","timestamp":"2026-11-05T00:00:01.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Done."}],"stopReason":"stop"}}"#,
        "\n",
    );
    assert_eq!(
        turns(NativeFormat::Pi, "2026-11-05T00-00-00-000Z_chat.jsonl", log),
        [
            ("user_message_chunk".into(), "Read café.txt.".into()),
            ("agent_message_chunk".into(), "Done.".into()),
        ]
    );
}

#[test]
fn pi_token_sum_overflow_returns_no_snapshot() {
    let log = concat!(
        r#"{"type":"message","id":"u1","parentId":null,"timestamp":"2026-11-05T00:00:00.000Z","message":{"role":"user","content":"Read the file."}}"#,
        "\n",
        r#"{"type":"message","id":"a1","parentId":"u1","timestamp":"2026-11-05T00:00:01.000Z","message":{"role":"assistant","content":[{"type":"text","text":"Done."}],"stopReason":"stop","usage":{"input":4611686018427387904,"output":0,"cacheRead":4611686018427387904,"cacheWrite":4611686018427387904}}}"#,
        "\n",
    );
    let mut reader = common::reader(NativeFormat::Pi, "chat", "chat.jsonl");
    let result = reader
        .push(log.as_bytes(), None)
        .and_then(|()| reader.finish_native(None));
    assert!(matches!(result, Err(SnapshotError::NativeTokenOverflow)));
}
