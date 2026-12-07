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
                s.kind().map(WaitKind::as_sql),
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
fn hook_waits_carry_the_permission_or_question_kind() {
    use serde_json::json;
    for (provider, event, payload, expected) in [
        (
            Provider::Claude,
            "PermissionRequest",
            json!({}),
            Some("permission"),
        ),
        (Provider::Claude, "Elicitation", json!({}), Some("question")),
        (
            Provider::Claude,
            "Notification",
            json!({"notification_type": "permission_prompt"}),
            Some("permission"),
        ),
        (
            Provider::Claude,
            "Notification",
            json!({"notification_type": "elicitation_dialog"}),
            Some("question"),
        ),
        (
            Provider::Claude,
            "Notification",
            json!({"notification_type": "agent_needs_input"}),
            None,
        ),
        (Provider::Claude, "PreToolUse", json!({}), None),
        (Provider::Codex, "Stop", json!({}), None),
        (
            Provider::Claude,
            "StopFailure",
            json!({"error": "quota"}),
            None,
        ),
        (
            Provider::Claude,
            "StopFailure",
            json!({"error": "authentication_failed"}),
            Some("auth"),
        ),
        (Provider::Agy, "Stop", json!({"error": "quota"}), None),
    ] {
        let report = hook_state(provider, event, &payload).unwrap();
        assert_eq!(
            report.kind().map(WaitKind::as_sql),
            expected,
            "{provider} {event} {payload}"
        );
        if expected.is_some() {
            assert!(matches!(report, AgentState::Waiting { .. }));
        }
    }
}

#[test]
fn maps_every_hook_event_in_the_state_table() {
    use serde_json::json;
    let empty = json!({});
    let notification = |kind: &str| json!({"notification_type": kind});
    type Expected<'a> = Option<(&'a str, Option<&'a str>)>;
    let cases: &[(Provider, &str, serde_json::Value, Expected)] = &[
        (
            Provider::Claude,
            "UserPromptSubmit",
            empty.clone(),
            Some(("working", None)),
        ),
        (
            Provider::Claude,
            "PreToolUse",
            empty.clone(),
            Some(("working", None)),
        ),
        (
            Provider::Claude,
            "PostToolUse",
            empty.clone(),
            Some(("working", None)),
        ),
        (
            Provider::Claude,
            "PermissionRequest",
            empty.clone(),
            Some(("blocked", None)),
        ),
        (
            Provider::Claude,
            "Elicitation",
            empty.clone(),
            Some(("blocked", None)),
        ),
        (
            Provider::Claude,
            "Notification",
            notification("permission_prompt"),
            Some(("blocked", None)),
        ),
        (
            Provider::Claude,
            "Notification",
            notification("elicitation_dialog"),
            Some(("blocked", None)),
        ),
        (
            Provider::Claude,
            "Notification",
            notification("agent_needs_input"),
            Some(("blocked", None)),
        ),
        (
            Provider::Claude,
            "Notification",
            notification("idle_prompt"),
            Some(("done", None)),
        ),
        (
            Provider::Claude,
            "Notification",
            notification("auth_success"),
            None,
        ),
        (Provider::Claude, "Notification", empty.clone(), None),
        (
            Provider::Claude,
            "Stop",
            empty.clone(),
            Some(("done", None)),
        ),
        (
            Provider::Claude,
            "StopFailure",
            json!({"error": "rate_limit"}),
            Some(("error", Some("rate_limit"))),
        ),
        (
            Provider::Claude,
            "StopFailure",
            json!({"error": "authentication_failed"}),
            Some(("blocked", Some("authentication_failed"))),
        ),
        (
            Provider::Claude,
            "StopFailure",
            empty.clone(),
            Some(("error", None)),
        ),
        (
            Provider::Claude,
            "PreToolUse",
            json!({"agent_id": "explorer"}),
            None,
        ),
        (
            Provider::Claude,
            "Stop",
            json!({"agent_id": ""}),
            Some(("done", None)),
        ),
        (Provider::Claude, "SessionStart", empty.clone(), None),
        (Provider::Claude, "Interrupt", empty.clone(), None),
        (
            Provider::Codex,
            "UserPromptSubmit",
            empty.clone(),
            Some(("working", None)),
        ),
        (
            Provider::Codex,
            "PreToolUse",
            empty.clone(),
            Some(("working", None)),
        ),
        (
            Provider::Codex,
            "PostToolUse",
            empty.clone(),
            Some(("working", None)),
        ),
        // Codex runs this hook before its auto-reviewer, so the approval box on screen owns it.
        (Provider::Codex, "PermissionRequest", empty.clone(), None),
        (Provider::Codex, "Stop", empty.clone(), Some(("done", None))),
        (
            Provider::Codex,
            "Interrupt",
            empty.clone(),
            Some(("done", None)),
        ),
        (Provider::Codex, "StopFailure", empty.clone(), None),
        (Provider::Codex, "SessionStart", empty.clone(), None),
        (
            Provider::Agy,
            "PreInvocation",
            empty.clone(),
            Some(("working", None)),
        ),
        (
            Provider::Agy,
            "PostToolUse",
            empty.clone(),
            Some(("working", None)),
        ),
        (Provider::Agy, "Stop", empty.clone(), Some(("done", None))),
        (
            Provider::Agy,
            "Stop",
            json!({"error": ""}),
            Some(("done", None)),
        ),
        (
            Provider::Agy,
            "Stop",
            json!({"error": "quota"}),
            Some(("error", Some("quota"))),
        ),
        (Provider::Agy, "PreToolUse", empty.clone(), None),
    ];
    for (provider, event, payload, expected) in cases {
        let got = hook_state(*provider, event, payload);
        let got = got
            .as_ref()
            .map(|report| (report.as_sql(), report.detail()));
        assert_eq!(got, *expected, "{provider} {event} {payload}");
    }
}

/// The order a live Codex seat sent on 2026-10-19 while it asked the owner one question.
#[test]
fn a_codex_question_waits_through_its_sleeps_until_the_reply() {
    use serde_json::json;
    let state = |event: &str, payload: serde_json::Value| {
        hook_state(Provider::Codex, event, &payload)
            .map(|s| (s.as_sql(), s.kind().map(WaitKind::as_sql)))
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
