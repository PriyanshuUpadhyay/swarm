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
        r#"{"type":"SYSTEM_MESSAGE","status":"DONE","source":"SYSTEM_SDK","step_index":0,"created_at":"2026-12-08T09:59:59Z","content":"The following is a <SYSTEM_MESSAGE> not actually sent by the user.\nThe following system message was injected by a SessionStart hook:\n[agent-host: swarm-app]"}"#,
        "\n",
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

    assert_eq!(
        events
            .iter()
            .filter(|e| e["type"] == "system_message" && e["kind"] == "injected")
            .count(),
        2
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

#[test]
fn swarm_mcp_ask_user_question_normalizes_across_agy_claude_codex_and_pi() {
    let answers_json = r#"{"answers":[{"question":"Scope?","answer":"All CLIs"},{"question":"Notes?","answer":"Fast tabs"}]}"#;
    let answers_escaped = serde_json::to_string(answers_json).unwrap();

    let read_events = |format: NativeFormat, id: &str, path: &str, log: &str| -> Vec<Value> {
        let mut reader = common::reader(format, id, path);
        reader.push(log.as_bytes(), None).unwrap();
        reader
            .finish_native(None)
            .unwrap()
            .lines
            .iter()
            .flat_map(|l| &l.events)
            .map(|e| serde_json::to_value(e).unwrap())
            .collect()
    };

    // AGY via `call_mcp_tool`, including single-question shorthand + `choices`/`multiSelect`
    let agy_log = format!(
        "{}\n{}\n",
        r#"{"type":"PLANNER_RESPONSE","status":"DONE","source":"MODEL","step_index":2,"created_at":"2026-12-10T10:00:01Z","tool_calls":[{"name":"call_mcp_tool","args":{"ServerName":"swarm","ToolName":"ask_user_question","Arguments":{"question":"Scope?","header":"Scope","multiSelect":true,"choices":[{"label":"All CLIs","description":"All four"}]}}}]}"#,
        format_args!(
            r#"{{"type":"MCP_TOOL","status":"DONE","source":"MODEL","step_index":3,"created_at":"2026-12-10T10:00:02Z","content":{answers_escaped}}}"#
        )
    );
    let agy_events = read_events(NativeFormat::Agy, "agy-mcp-q", "chat.jsonl", &agy_log);

    assert!(agy_events.iter().any(|e| e["type"] == "elicitation"
        && e["questions"][0]["header"] == "Scope"
        && e["questions"][0]["multi_select"] == true
        && e["questions"][0]["options"][0]["description"] == "All four"));
    assert!(agy_events.iter().any(|e| e["type"] == "elicitation_result"
        && e["answers"][0]["answer"] == "All CLIs"
        && e["answers"][1]["answer"] == "Fast tabs"));

    // Claude via `mcp__swarm__ask_user_question`, plus a Bash result containing answers JSON
    // that must stay a `tool_call_update` rather than becoming an `elicitation_result`,
    // and a split-reader follower that starts at the tool_result line.
    let claude_result_line = format!(
        r#"{{"type":"user","uuid":"u1","sessionId":"s1","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"q1","content":[{{"type":"text","text":{answers_escaped}}}]}}]}}}}"#
    );

    let claude_log = format!(
        "{}\n{}\n{}\n{}\n",
        r#"{"type":"assistant","uuid":"a1","sessionId":"s1","message":{"role":"assistant","content":[{"type":"tool_use","id":"q1","name":"mcp__swarm__ask_user_question","input":{"questions":[{"question":"Scope?","header":"Scope","options":[{"label":"All CLIs","description":"All four"}],"multi_select":true}]}}]}}"#,
        claude_result_line,
        r#"{"type":"assistant","uuid":"a2","sessionId":"s1","message":{"role":"assistant","content":[{"type":"tool_use","id":"b1","name":"Bash","input":{"command":"cat answers.json"}}]}}"#,
        format_args!(
            r#"{{"type":"user","uuid":"u2","sessionId":"s1","message":{{"role":"user","content":[{{"type":"tool_result","tool_use_id":"b1","content":{answers_escaped}}}]}}}}"#
        ),
    );

    let claude_events = read_events(
        NativeFormat::Claude,
        "claude-mcp-q",
        "claude.jsonl",
        &claude_log,
    );

    assert!(claude_events.iter().any(|e| e["type"] == "elicitation"
        && e["tool_call_id"] == "q1"
        && e["questions"][0]["multi_select"] == true));
    assert!(
        claude_events
            .iter()
            .any(|e| e["type"] == "elicitation_result"
                && e["tool_call_id"] == "q1"
                && e["answers"][0]["answer"] == "All CLIs")
    );
    assert!(claude_events.iter().any(|e| e["type"] == "tool_call_update"
        && e["tool_call_id"] == "b1"
        && e["status"] == "completed"));

    let claude_tail_events = read_events(
        NativeFormat::Claude,
        "claude-mcp-q-tail",
        "claude.jsonl",
        &format!("{claude_result_line}\n"),
    );
    assert!(
        claude_tail_events
            .iter()
            .any(|e| e["type"] == "elicitation_result"
                && e["tool_call_id"] == "q1"
                && e["answers"][0]["answer"] == "All CLIs")
    );

    // Codex via `mcp__swarm__ask_user_question` (shorthand + `choices`), plus a non-question
    // `exec_command` returning answers JSON that must stay a `tool_call_update`, plus split tail.
    let codex_result_line = format!(
        r#"{{"type":"response_item","payload":{{"type":"function_call_output","call_id":"c1","output":{answers_escaped}}}}}"#
    );
    let codex_log = format!(
        "{}\n{}\n{}\n{}\n",
        r#"{"type":"response_item","payload":{"type":"function_call","name":"mcp__swarm__ask_user_question","arguments":"{\"question\":\"Scope?\",\"choices\":[{\"label\":\"All CLIs\"}],\"multiSelect\":true}","call_id":"c1"}}"#,
        codex_result_line,
        r#"{"type":"response_item","payload":{"type":"function_call","name":"exec_command","arguments":"{\"cmd\":\"cat answers.json\"}","call_id":"s1"}}"#,
        format_args!(
            r#"{{"type":"response_item","payload":{{"type":"function_call_output","call_id":"s1","output":{answers_escaped}}}}}"#
        )
    );
    let codex_events = read_events(
        NativeFormat::Codex,
        "codex-mcp-q",
        "rollout.jsonl",
        &codex_log,
    );

    assert!(codex_events.iter().any(|e| e["type"] == "elicitation"
        && e["questions"][0]["question"] == "Scope?"
        && e["questions"][0]["multi_select"] == true
        && e["questions"][0]["options"][0]["label"] == "All CLIs"));
    assert!(
        codex_events
            .iter()
            .any(|e| e["type"] == "elicitation_result"
                && e["tool_call_id"] == "c1"
                && e["answers"][0]["answer"] == "All CLIs")
    );
    assert!(
        codex_events
            .iter()
            .any(|e| e["type"] == "tool_call_update" && e["tool_call_id"] == "s1")
    );

    let codex_tail_events = read_events(
        NativeFormat::Codex,
        "codex-mcp-q-tail",
        "rollout.jsonl",
        &format!("{codex_result_line}\n"),
    );
    assert!(
        codex_tail_events
            .iter()
            .any(|e| e["type"] == "elicitation_result"
                && e["tool_call_id"] == "c1"
                && e["answers"][0]["answer"] == "All CLIs")
    );

    // Pi via `ask_user_question` single-question shorthand + `choices` + `multi_select`
    let pi_log = format!(
        "{}\n{}\n",
        r#"{"type":"message","id":"m1","timestamp":"2026-12-10T10:00:01Z","message":{"role":"assistant","content":[{"type":"toolCall","id":"p1","name":"ask_user_question","arguments":{"question":"Scope?","header":"Scope","choices":[{"label":"All CLIs","description":"All four"}],"multi_select":true}}]}}"#,
        format_args!(
            r#"{{"type":"message","id":"m2","timestamp":"2026-12-10T10:00:02Z","message":{{"role":"toolResult","toolCallId":"p1","toolName":"ask_user_question","content":[{{"type":"text","text":{answers_escaped}}}]}}}}"#
        ),
    );
    let pi_events = read_events(NativeFormat::Pi, "pi-mcp-q", "pi.jsonl", &pi_log);

    assert!(pi_events.iter().any(|e| e["type"] == "elicitation"
        && e["tool_call_id"] == "p1"
        && e["questions"][0]["header"] == "Scope"
        && e["questions"][0]["multi_select"] == true
        && e["questions"][0]["options"][0]["description"] == "All four"));
    assert!(pi_events.iter().any(|e| e["type"] == "elicitation_result"
        && e["tool_call_id"] == "p1"
        && e["answers"][1]["answer"] == "Fast tabs"));
}
