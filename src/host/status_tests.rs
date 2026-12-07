// Hook-state mappings and terminal status-report tests.

use super::*;
use crate::agent_state::{AgentState, WaitKind};
use crate::providers::Provider;

#[test]
fn program_status_maps_the_root_record() {
    let state = |body: &str, seen_work: bool| {
        program_status(body, seen_work).map(|s| {
            (
                s.as_sql(),
                s.kind().map(WaitKind::as_str),
                s.detail().map(str::to_owned),
            )
        })
    };
    assert_eq!(
        state("state=working:app=pi", false),
        Some(("working", None, None))
    );
    assert_eq!(
        state("state=blocked:kind=question", true),
        Some(("blocked", Some("question"), None))
    );
    assert_eq!(state("state=blocked:kind=auth", true), None);
    assert_eq!(state("state=blocked", true), Some(("blocked", None, None)));
    assert_eq!(state("state=done:app=pi", true), Some(("done", None, None)));
    // pi reports idle when it starts and when the owner cancels a run.
    assert_eq!(state("state=idle:app=pi", false), None);
    assert_eq!(state("state=idle:app=pi", true), Some(("done", None, None)));
    // "rate limited", base64 without padding.
    assert_eq!(
        state("state=error:msg=cmF0ZSBsaW1pdGVk", true),
        Some(("error", None, Some("rate limited".into())))
    );
    assert_eq!(state("state=working:id=build/test", true), None);
    assert_eq!(state("state=clear", true), None);
    assert_eq!(state("state=paused", true), None);
    assert_eq!(state("app=pi", true), None);
    // A message with a newline ("a\nb") or bad base64 discards the report, but a pair with
    // a byte outside the value set is skipped.
    assert_eq!(state("state=error:msg=YQpi", true), None);
    assert_eq!(state("state=error:msg=A", true), None);
    assert_eq!(
        state("state=error:msg=***", true),
        Some(("error", None, None))
    );
    // A malformed pair is skipped and the rest still counts.
    assert_eq!(state("junk:state=done", true), Some(("done", None, None)));
}

#[test]
fn status_scanner_finds_reports_across_reads() {
    let mut scanner = StatusScanner::default();
    assert!(scanner.push(b"text \x1b]75").is_empty());
    assert_eq!(scanner.push(b"01;state=working\x07more"), ["state=working"]);
    assert!(scanner.push(b"\x1b]7501;state=do").is_empty());
    assert_eq!(
        scanner.push(b"ne\x1b\\\x1b]0;title\x07\x1b]7501;state=idle\x1b\\"),
        ["state=done", "state=idle"]
    );
    let mut long = b"\x1b]7501;state=working:msg=".to_vec();
    long.extend(std::iter::repeat_n(b'A', 5000));
    long.extend(b"\x07\x1b]7501;state=done\x07");
    assert_eq!(scanner.push(&long), ["state=done"]);
}
#[test]
fn maps_provider_hooks_to_turn_reports() {
    use AgentState::{Done, Failed, Waiting, Working};
    use Provider::{Agy, Claude, Codex};
    use WaitKind::{Auth, Permission, Question};
    use serde_json::json;

    let empty = json!({});
    let note = |kind| json!({"notification_type": kind});
    let failure = |error| json!({"error": error});
    let done = AgentState::DONE;
    let wait = AgentState::waiting;
    let auth = Waiting {
        kind: Some(Auth),
        detail: Some("authentication_failed".into()),
    };
    let cases = [
        (Claude, "UserPromptSubmit", empty.clone(), Some(Working)),
        (
            Claude,
            "PermissionRequest",
            empty.clone(),
            Some(wait(Some(Permission))),
        ),
        (
            Claude,
            "Elicitation",
            empty.clone(),
            Some(wait(Some(Question))),
        ),
        (
            Claude,
            "StopFailure",
            failure("authentication_failed"),
            Some(auth),
        ),
        (
            Claude,
            "StopFailure",
            failure("quota"),
            Some(Failed(Some("quota".into()))),
        ),
        (
            Claude,
            "Notification",
            note("permission_prompt"),
            Some(wait(Some(Permission))),
        ),
        (
            Claude,
            "Notification",
            note("elicitation_dialog"),
            Some(wait(Some(Question))),
        ),
        (
            Claude,
            "Notification",
            note("agent_needs_input"),
            Some(wait(None)),
        ),
        (
            Claude,
            "Notification",
            note("idle_prompt"),
            Some(done.clone()),
        ),
        (Codex, "PermissionRequest", empty.clone(), None),
        (
            Codex,
            "Interrupt",
            empty.clone(),
            Some(Done {
                reply: None,
                by_owner: true,
            }),
        ),
        (Agy, "PreInvocation", empty.clone(), Some(Working)),
        (Agy, "Stop", empty, Some(done)),
        (
            Agy,
            "Stop",
            failure("quota"),
            Some(Failed(Some("quota".into()))),
        ),
    ];
    for (provider, event, payload, expected) in cases {
        assert_eq!(
            hook_state(provider, event, &payload),
            expected,
            "{provider} {event} {payload}"
        );
    }

    let stop = json!({"last_assistant_message": "Reply"});
    assert_eq!(
        hook_state(Claude, "Stop", &stop),
        Some(Done {
            reply: Some("Reply".into()),
            by_owner: false
        })
    );
}

/// The order a live Codex seat sent on 2026-10-19 while it asked the owner one question.
#[test]
fn a_codex_question_waits_through_its_sleeps_until_the_reply() {
    use serde_json::json;
    let state = |event: &str, payload: serde_json::Value| {
        hook_state(Provider::Codex, event, &payload)
            .map(|s| (s.as_sql(), s.kind().map(WaitKind::as_str)))
    };
    let ask = json!({"tool_name": "request_user_input_async"});
    assert_eq!(
        state("PreToolUse", ask.clone()),
        Some(("blocked", Some("question")))
    );
    assert_eq!(
        state("PostToolUse", ask),
        Some(("blocked", Some("question")))
    );
    // Codex 0.162 names the tool `sleep`; earlier builds named it `clocksleep`.
    for name in ["sleep", "clocksleep"] {
        let sleep = json!({ "tool_name": name });
        assert_eq!(state("PreToolUse", sleep.clone()), None);
        assert_eq!(state("PostToolUse", sleep), None);
    }
    let reply = json!({"prompt": "<send_user_message_question_reply>\n[]"});
    assert_eq!(state("UserPromptSubmit", reply), Some(("working", None)));
    assert_eq!(
        state("PreToolUse", json!({"tool_name": "Bash"})),
        Some(("working", None))
    );
}
