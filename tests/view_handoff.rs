use serde_json::{Value, json};
use swarm::providers::Provider;
use swarm::view::{
    handoff,
    transcript::{Record, Row, reader_rows::ReaderRows},
};

fn rows(events: Vec<Value>) -> Vec<Row> {
    ReaderRows::from_records(
        events
            .into_iter()
            .enumerate()
            .map(|(i, e)| Record::new(serde_json::from_value(e).unwrap(), i.to_string(), false)),
        false,
        false,
    )
    .unfolded_rows()
}
fn message(kind: &str, text: &str) -> Value {
    json!({"type":kind,"text":text})
}
fn end(reason: &str) -> Value {
    json!({"type":"turn_ended","reason":reason})
}
/// A chair is ready before its log exists. AGY reports its conversation id only after a turn,
/// so its idle screen says it is ready.
#[test]
fn a_chair_is_ready_before_its_log_and_an_agy_chair_at_its_idle_prompt() {
    let session = json!({"chair_provider":"codex","chair_id":"ready","chair_log":null});
    assert!(handoff::ready(&session, Provider::Codex));
    assert!(!handoff::ready(&session, Provider::Claude));
    assert!(!handoff::ready(
        &json!({"chair_provider":"codex"}),
        Provider::Codex
    ));
    let agents =
        |state: Value| json!({"agents":[{"id":"orchestrator","alive":true,"state":state}]});
    assert!(handoff::agy_ready(&agents(json!("done"))));
    assert!(!handoff::agy_ready(&agents(json!(null))));
    assert!(!handoff::agy_ready(&agents(json!("blocked"))));
    assert!(!handoff::agy_ready(
        &json!({"agents":[{"id":"orchestrator","alive":false,"state":"done"}]})
    ));
}
#[test]
fn completed_summary() {
    let events = vec![
        message("agent_message_chunk", "old answer"),
        message("user_message_chunk", handoff::REQUEST),
        message("agent_message_chunk", "files and next step"),
    ];
    assert_eq!(handoff::summary_turn(&rows(events.clone()), 1), None);
    let mut events = events;
    events.push(end("completed"));
    assert_eq!(
        handoff::summary_turn(&rows(events), 1),
        Some(Some("files and next step".into()))
    );
}
/// A summary turn that ends early, by the owner or by a usage limit, has no summary, so the switch
/// stops waiting at once.
#[test]
fn interrupted_summary() {
    for interrupt in [
        vec![
            json!({"type":"system_message","kind":"interrupted","text":"[Request interrupted by user]"}),
        ],
        vec![end("aborted")],
        vec![
            json!({"type":"error","message":"Claude rate limit (seven_day)"}),
            end("aborted"),
        ],
    ] {
        let mut events = vec![
            message("user_message_chunk", handoff::REQUEST),
            message("agent_message_chunk", "Goal: fix the"),
        ];
        events.extend(interrupt);
        assert_eq!(handoff::summary_turn(&rows(events.clone()), 0), Some(None));
        events.extend([
            message("user_message_chunk", "Carry on"),
            message("agent_message_chunk", "Done"),
            end("completed"),
        ]);
        assert_eq!(handoff::summary_turn(&rows(events), 0), Some(None));
    }
}
#[test]
fn chat_text() {
    let context = handoff::chat_text(&rows(vec![
        message("user_message_chunk", "Fix the menu"),
        json!({"type":"tool_call_update","content":"secret tool output"}),
        message("agent_message_chunk", "I found the filter"),
    ]))
    .unwrap();
    assert!(context.contains("User: Fix the menu"));
    assert!(context.contains("Agent: I found the filter"));
    assert!(!context.contains("secret tool output"));
    assert!(handoff::chat_text(&[]).is_none());
}
#[test]
fn context_limits_and_delivery_instructions() {
    // The whole chat goes over, not only its last messages.
    let events = (0..20)
        .map(|i| message("user_message_chunk", &format!("message-{i:02}")))
        .collect();
    let context = handoff::chat_text(&rows(events)).unwrap();
    assert!(context.contains("message-00"));
    assert!(context.contains("message-19"));
    let long = "é".repeat(13_000);
    let summary = rows(vec![
        message("user_message_chunk", handoff::REQUEST),
        message("agent_message_chunk", &long),
        end("completed"),
    ]);
    assert_eq!(
        handoff::summary_turn(&summary, 0)
            .flatten()
            .unwrap()
            .chars()
            .count(),
        12_000
    );
    assert!(handoff::file_message("/h/chat.md").contains("/h/chat.md"));
}
