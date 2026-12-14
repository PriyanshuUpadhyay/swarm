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
fn recovery_carries_pi_skill_as_the_owner_request_without_expanded_instructions() {
    let words = format!("{}Do not publish", "review\n".repeat(125));
    let skill = format!(
        "<skill name=\"plan\" location=\"/private/SKILL.md\">\nPrivate expansion\n</skill>\n\n{words}"
    );
    let log = history(
        NativeFormat::Pi,
        &[
            json!({"type":"message","id":"u1","message":{"role":"user","content":"Prepare release"}}),
            json!({"type":"message","id":"u2","message":{"role":"user","content":[{"type":"text","text":skill}]}}),
        ],
    );

    let rows = log.recovery_rows().unwrap();
    assert_eq!(rows.last().unwrap().kind(), view::RowKind::User);
    assert_eq!(
        handoff::chat_text(&rows).unwrap(),
        format!("User: Prepare release\n\nUser: /skill:plan {words}")
    );
    assert!(log.unfolded_rows().last().unwrap().command().is_some());
}

#[test]
fn pi_question_errors_and_cancellations_are_not_owner_answers() {
    let ask = json!({"type":"message","message":{"role":"assistant","content":[{"type":"toolCall","id":"q","name":"ask_user_question","arguments":{"question":"Publish?"}}]}});
    let reply = |error, details, text| json!({"type":"message","message":{"role":"toolResult","toolName":"ask_user_question","toolCallId":"q","isError":error,"details":details,"content":[{"type":"text","text":text}]}});

    for result in [
        reply(true, json!({}), "Permission denied"),
        reply(false, json!({"answer":null}), "The owner did not answer."),
        reply(
            false,
            json!({"cancelled":true}),
            "The owner cancelled the question.",
        ),
    ] {
        let log = history(NativeFormat::Pi, &[ask.clone(), result]);
        assert!(log.recovery_rows().is_err());
        assert!(
            !handoff::chat_text(&log.unfolded_rows())
                .unwrap()
                .contains("Owner answer:")
        );
    }

    let log = history(
        NativeFormat::Pi,
        &[ask, reply(false, json!({"answer":"No"}), "No")],
    );
    assert!(
        handoff::chat_text(&log.recovery_rows().unwrap())
            .unwrap()
            .contains("Owner answer: No")
    );
}

#[test]
fn recovery_rejects_partly_readable_pi_input() {
    let log = history(
        NativeFormat::Pi,
        &[
            json!({"type":"message","message":{"role":"user","content":[{"type":"text","text":"Publish"},{"type":"text","text":["Do not publish"]}]}}),
        ],
    );
    assert!(log.recovery_rows().is_err());
    assert!(log.unfolded_rows()[0].text.contains("Publish"));
}

#[test]
fn codex_rollback_cannot_hide_a_completed_action_from_recovery() {
    let prompt = |text| json!({"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":text}]}});
    let rollback =
        json!({"type":"event_msg","payload":{"type":"thread_rolled_back","num_turns":1}});
    let mut lines = vec![prompt("Discard this"), rollback, prompt("Continue here")];
    let clean = history(NativeFormat::Codex, &lines);
    assert_eq!(
        handoff::chat_text(&clean.recovery_rows().unwrap()).unwrap(),
        "User: Continue here"
    );

    lines.splice(1..1, [
        json!({"type":"response_item","payload":{"type":"function_call","name":"send","call_id":"s","arguments":"{}"}}),
        json!({"type":"response_item","payload":{"type":"function_call_output","call_id":"s","output":"sent"}}),
    ]);
    let log = history(NativeFormat::Codex, &lines);
    assert!(log.recovery_rows().is_err());
    assert_eq!(
        handoff::chat_text(&log.unfolded_rows()).unwrap(),
        "User: Continue here"
    );
}

#[test]
fn recovery_keeps_task_results_without_expanding_checklist_snapshots() {
    let log = history(
        NativeFormat::Claude,
        &[
            json!({"type":"assistant","message":{"content":[{"type":"tool_use","id":"create","name":"TaskCreate","input":{"subject":"Check the draft"}}]}}),
            json!({"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"create"}]}}),
        ],
    );

    let rows = log.recovery_rows().unwrap();
    assert!(rows[0].todo().is_empty());
    assert!(
        handoff::chat_text(&rows)
            .unwrap()
            .contains("TaskCreate reported completion")
    );
    assert_eq!(log.unfolded_rows()[0].todo()[0].text, "Check the draft");
}

#[test]
fn recovery_requires_delivery_of_dequeued_owner_input() {
    let request = json!({"type":"user","message":{"content":"Send once"}});
    let queued = json!({"type":"queue-operation","operation":"enqueue","content":"Stop"});
    for (taken, delivered) in [
        (
            json!({"type":"queue-operation","operation":"dequeue"}),
            json!({"type":"user","message":{"content":"Stop"}}),
        ),
        (
            json!({"type":"queue-operation","operation":"remove","reason":"absorbed_mid_turn","content":"Stop"}),
            json!({"type":"attachment","attachment":{"type":"queued_command","origin":{"kind":"human"},"prompt":"Stop"}}),
        ),
    ] {
        let mut lines = vec![request.clone(), queued.clone(), taken];
        assert!(
            history(NativeFormat::Claude, &lines)
                .recovery_rows()
                .is_err()
        );

        lines.push(delivered);
        let rows = history(NativeFormat::Claude, &lines)
            .recovery_rows()
            .unwrap();
        assert_eq!(
            handoff::chat_text(&rows).unwrap(),
            "User: Send once\n\nUser: Stop"
        );
    }

    let withdrawn = json!({"type":"queue-operation","operation":"popAll","content":"Stop"});
    let rows = history(NativeFormat::Claude, &[request, queued, withdrawn])
        .recovery_rows()
        .unwrap();
    assert_eq!(handoff::chat_text(&rows).unwrap(), "User: Send once");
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
