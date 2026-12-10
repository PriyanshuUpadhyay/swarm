//! Main-path integration test for Swarm's unified `swarm mcp` question tool:
//! `swarm mcp` -> `swarm agents --json` -> `swarm answer --answers` -> MCP tool result.

use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[test]
fn swarm_mcp_ask_user_question_roundtrips_multi_question_batch_via_cli() {
    let home = std::env::temp_dir().join(format!("swarm-mcp-e2e-{}", uuid::Uuid::now_v7()));
    std::fs::create_dir_all(&home).unwrap();
    let root = home.join(".swarm");
    std::fs::create_dir_all(root.join("adapters")).unwrap();
    std::fs::write(
        root.join("adapters/fake.conf"),
        "self = printf '%s\\n' '%0'\nspawn = printf '%s\\n' '%1'\nring = true\nlist = printf '%s\\n' '%1'\nclose = true\ncapture = true\nscreen = true\ninterrupt = true\n",
    )
    .unwrap();
    let db = swarm::store::open(&root.join("swarm.db")).unwrap();
    let session = swarm::store::create_session(
        &db,
        swarm::message::TalkMode::Lane,
        &home,
        Some(("agy", "conv-1")),
        Some("fake"),
    )
    .unwrap();
    swarm::store::add_agent(&db, &session, "orchestrator", "chat").unwrap();
    swarm::store::set_pane(&db, &session, "orchestrator", "%1").unwrap();
    swarm::store::set_provider(
        &db,
        &session,
        "orchestrator",
        swarm::providers::Provider::Agy,
    )
    .unwrap();
    drop(db);

    let bin = env!("CARGO_BIN_EXE_swarm");
    let mut mcp = Command::new(bin)
        .arg("mcp")
        .env("SWARM_HOME", &home)
        .env("SWARM_SESSION_ID", &session)
        .env("SWARM_AGENT_ID", "orchestrator")
        .env("SWARM_ADAPTER", "fake")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let mut mcp_in = mcp.stdin.take().unwrap();
    let mut mcp_out = BufReader::new(mcp.stdout.take().unwrap());

    let mut send = |v: Value| {
        writeln!(mcp_in, "{v}").unwrap();
        mcp_in.flush().unwrap();
    };
    let mut recv = || -> Value {
        let mut line = String::new();
        mcp_out.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    };

    send(
        json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-03-26"}}),
    );
    let init = recv();
    assert_eq!(init["result"]["serverInfo"]["name"], "swarm");

    send(json!({"jsonrpc":"2.0","method":"notifications/initialized"}));
    send(json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}));
    let list = recv();
    assert_eq!(list["result"]["tools"][0]["name"], "ask_user_question");

    // Start a 3-question batch (single-choice, multi-select MCQ, free-text).
    send(json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "ask_user_question",
            "arguments": {
                "questions": [
                    {
                        "question": "Which provider?",
                        "header": "Scope",
                        "options": [
                            {"label": "All CLIs", "description": "AGY, Claude, Codex, Pi"},
                            {"label": "AGY only"}
                        ]
                    },
                    {
                        "question": "Pick features",
                        "header": "Features",
                        "multi_select": true,
                        "options": [{"label": "Tabs"}, {"label": "Typing"}]
                    },
                    {
                        "question": "Any custom note?"
                    }
                ]
            }
        }
    }));

    // Poll `swarm agents --json` until the structured multi-question prompt surfaces.
    let deadline = Instant::now() + Duration::from_secs(5);
    let prompt_id = loop {
        let out = Command::new(bin)
            .args(["agents", "--json"])
            .env("SWARM_HOME", &home)
            .env("SWARM_SESSION_ID", &session)
            .env("SWARM_ADAPTER", "fake")
            .env_remove("SWARM_AGENT_ID")
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
        let agent = &parsed["agents"][0];
        if let Some(id) = agent["prompt"]["id"].as_str() {
            assert_eq!(agent["state"], "blocked");
            assert_eq!(agent["state_kind"], "question");
            assert_eq!(agent["prompt"]["questions"].as_array().unwrap().len(), 3);
            assert_eq!(agent["prompt"]["input"], true);
            break id.to_owned();
        }
        assert!(Instant::now() < deadline, "prompt never appeared: {parsed}");
        std::thread::sleep(Duration::from_millis(50));
    };

    // Submit all 3 answers in one `--answers` call.
    let batch = json!({
        "answers": [
            {"selected": ["All CLIs"], "text": ""},
            {"selected": ["Tabs", "Typing"], "text": "fast"},
            {"selected": [], "text": "ship it"}
        ]
    });
    let mut ans = Command::new(bin)
        .args(["answer", "orchestrator", &prompt_id, "--answers"])
        .env("SWARM_HOME", &home)
        .env("SWARM_SESSION_ID", &session)
        .env("SWARM_ADAPTER", "fake")
        .env_remove("SWARM_AGENT_ID")
        .env_remove("SWARM_PTY_PANE")
        .env_remove("TMUX_PANE")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    ans.stdin
        .take()
        .unwrap()
        .write_all(batch.to_string().as_bytes())
        .unwrap();
    let ans_out = ans.wait_with_output().unwrap();
    assert!(
        ans_out.status.success(),
        "{}",
        String::from_utf8_lossy(&ans_out.stderr)
    );

    let call_resp = recv();
    assert_eq!(call_resp["id"], 3);
    assert_eq!(call_resp["result"]["isError"], false);
    let body: Value =
        serde_json::from_str(call_resp["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(body["answers"][0]["answer"], "All CLIs");
    assert_eq!(body["answers"][1]["answer"], "Tabs, Typing — fast");
    assert_eq!(body["answers"][2]["answer"], "ship it");

    drop(mcp_in);
    let status = mcp.wait().unwrap();
    assert!(status.success());
    let _ = std::fs::remove_dir_all(home);
}
