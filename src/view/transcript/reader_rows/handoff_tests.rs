use super::*;
use crate::view::handoff;
use serde_json::json;
use view::source::{EndPolicy, NativeFormat, SnapshotReader, SourceMeta};

fn history(format: NativeFormat, lines: &[impl std::fmt::Display]) -> ReaderRows {
    let meta = SourceMeta {
        source_id: "test".into(),
    };
    let mut reader = SnapshotReader::with_format(meta, 0, EndPolicy::CompleteLines, format);
    for line in lines {
        reader.push(format!("{line}\n").as_bytes(), None).unwrap();
    }

    let mut state = ReaderRows::empty(0, format == NativeFormat::Codex);
    for line in reader.finish_native(None).unwrap().lines {
        state.ingest(line.start_byte, line.end_byte, &line.events);
    }
    state
}

#[test]
fn handoff_keeps_answers_with_their_questions_not_object_order() {
    let log = history(
        NativeFormat::Claude,
        &[
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"q","name":"AskUserQuestion","input":{"questions":[
                {"question":"Publish?","options":[{"label":"No","description":"Keep private"}]},
                {"question":"Archive?","multiSelect":true,"options":["A","B"]}
            ]}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"q"}]},
               "toolUseResult":{"answers":{"Archive?":["A","B"],"Publish?":"No"}}}),
        ],
    );

    let text = handoff::chat_text(&log.recovery_rows().unwrap()).unwrap();
    assert!(text.contains("Publish?\nOwner answer: No"));
    assert!(text.contains("Archive?\nOwner answer: A\nB"));
    assert!(text.contains("No: Keep private"));

    let codex = history(
        NativeFormat::Codex,
        &[
            json!({"type":"response_item","payload":{"type":"function_call","name":"request_user_input","call_id":"c",
            "arguments":json!({"questions":[{"id":"release","question":"Publish?"},{"id":"save","question":"Archive?"}]}).to_string()}}),
            json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"c",
            "output":json!({"answers":{"save":{"answers":["Yes"]},"release":{"answers":["No"]}}}).to_string()}}),
        ],
    );

    let text = handoff::chat_text(&codex.recovery_rows().unwrap()).unwrap();
    assert!(text.contains("Publish?\nOwner answer: No"));
    assert!(text.contains("Archive?\nOwner answer: Yes"));
}

#[test]
fn recovery_keeps_progress_and_prior_context_but_not_the_switch_instruction_or_tool_data() {
    let prompt =
        handoff::recovery_message("runner", "quota", std::path::Path::new("/saved/worker.md"));
    let log = history(
        NativeFormat::Pi,
        &[
            json!({"type":"message","message":{"role":"user","content":prompt}}),
            json!({"type":"message","message":{"role":"assistant","content":[{"type":"text","text":"Found the draft"}]}}),
            json!({"type":"message","message":{"role":"user","content":"Swarm switched from X. Send once."}}),
            json!({"type":"message","message":{"role":"assistant","content":[{"type":"toolCall","id":"s","name":"send","arguments":{"body":"private input"}}]}}),
            json!({"type":"message","message":{"role":"toolResult","toolCallId":"s","content":[{"type":"text","text":"private output"}]}}),
        ],
    );

    let text = handoff::chat_text(&log.recovery_rows().unwrap()).unwrap();
    assert!(text.contains("/saved/worker.md"));
    assert!(!text.contains("User: Swarm switched from runner"));
    assert!(text.contains("Agent: Found the draft"));
    assert!(text.contains("User: Swarm switched from X. Send once."));
    assert!(text.contains("send reported completion"));
    assert!(!text.contains("private"));

    let manual = handoff::chat_text(&log.unfolded_rows()).unwrap();
    assert!(!manual.contains("reported completion"));
}

#[test]
fn automatic_handoff_stops_when_owner_input_or_progress_is_incomplete() {
    let request = json!({"type":"user","message":{"content":"Send once"}});
    let plan = json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"p","name":"ExitPlanMode","input":{"plan":"Send"}}]}});
    let long = format!("{}Do not send", "line\n".repeat(120));
    let decision = json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"p","content":long}]}});

    for tail in [
        vec![json!({"type":"queue-operation","operation":"enqueue","content":"Stop"})],
        vec![
            json!({"type":"attachment","attachment":{"type":"queued_command","origin":{"kind":"human"},"prompt":long}}),
        ],
        vec![
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"s","name":"send"}]}}),
        ],
        vec![plan, decision],
    ] {
        let mut lines = vec![request.clone()];
        lines.extend(tail);

        let state = history(NativeFormat::Claude, &lines);
        assert!(state.recovery_rows().is_err(), "{lines:?}");
        assert!(handoff::chat_text(&state.unfolded_rows()).is_some());
    }

    let malformed = [request.to_string(), r#"{"type":"user","message":"#.into()];
    assert!(
        history(NativeFormat::Claude, &malformed)
            .recovery_rows()
            .is_err()
    );
}
