use super::*;

fn payload() -> Value {
    json!({"hook_event_name":"PermissionRequest", "tool_name":"Bash",
    "tool_input":{"command":"touch /tmp/work/probe.txt"},
    "permission_suggestions":[
        {"type":"setMode", "mode":"acceptEdits", "destination":"session"},
        {"type":"addDirectories", "directories":["/tmp/work"], "destination":"session"},
        {"type":"addRules", "rules":[{"toolName":"Bash", "ruleContent":"touch:*"}], "behavior":"allow", "destination":"localSettings"}
    ]})
}

#[test]
fn screen_choices_match_suggestion_types_instead_of_array_positions() {
    let p = payload();
    for (label, index) in [
        (
            "Yes, and always allow access to\n/tmp/work from this project",
            1,
        ),
        ("Yes, allow all edits during this session", 0),
        ("Yes, and don't ask again", 2),
        ("Yes, and don't ask again for: touch:*", 2),
    ] {
        assert_eq!(
            decision(&p, label),
            Some(
                json!({"behavior":"allow", "updatedPermissions":[p["permission_suggestions"][index]]})
            ),
            "{label}"
        );
    }
    assert_eq!(decision(&p, "Yes"), Some(json!({"behavior":"allow"})));
    assert_eq!(decision(&p, "No").unwrap()["behavior"], "deny");
    for label in [
        "Yes, and switch to auto mode · auto mode handles these prompts for you",
        "Yes, and always allow access to /tmp/work-more from this project",
        "Yes, and don't ask again for: rm:*",
        "Trust this folder",
    ] {
        assert_eq!(decision(&p, label), None, "{label}");
    }
}

#[test]
fn missing_or_ambiguous_suggestions_use_the_key_path() {
    let mut p = payload();
    let duplicate = p["permission_suggestions"][2].clone();
    p["permission_suggestions"]
        .as_array_mut()
        .unwrap()
        .push(duplicate);
    assert_eq!(decision(&p, "Yes, and don't ask again"), None);
    p["permission_suggestions"] = json!([]);
    assert_eq!(decision(&p, "Yes, and don't ask again"), None);
    assert_eq!(decision(&p, "Yes"), Some(json!({"behavior":"allow"})));
}

#[test]
fn a_request_must_match_the_current_tool_and_permission_screen() {
    let screen = include_str!("../../tests/fixtures/screens/claude-waiting.txt");
    let mut prompt = crate::screen::prompt(screen).unwrap();
    let mut p = payload();
    assert!(matches_prompt(&p, &prompt));
    p["tool_input"]["command"] = json!("touch /tmp/different.txt");
    assert!(!matches_prompt(&p, &prompt));
    p = payload();
    prompt.question = "Do you trust this folder?".into();
    assert!(!matches_prompt(&p, &prompt));
    p["tool_name"] = json!("AskUserQuestion");
    assert!(!is_request(&p));
    p["tool_name"] = json!("ExitPlanMode");
    assert!(!is_request(&p));
}

#[test]
fn late_stop_failure_keeps_the_replacement_claude_session_waiting() {
    let session = uuid::Uuid::now_v7().to_string();
    let root = std::env::temp_dir().join(format!("swarm-permission-{session}"));
    let mut failure = json!({
        "hook_event_name": "StopFailure",
        "session_id": "aaaaaaaa-d790-71d0-a700-e881b817e512",
        "error": "rate_limit"
    });

    // The old hook committed its state, but the replacement published before cleanup.
    let mut request = payload();
    request["session_id"] = json!("aaaaaaaa-d791-7ba1-9990-cb8b3ef3fc7a");
    let id = add_permission_request(&root, &session, "worker", &request, 1000).unwrap();
    close_permission_requests(&root, &session, "worker", &failure, 101).unwrap();
    let after_old = poll_permission_request(&root, &session, &id, 102).unwrap();

    failure["session_id"] = request["session_id"].clone();
    close_permission_requests(&root, &session, "worker", &failure, 103).unwrap();
    let after_current = poll_permission_request(&root, &session, &id, 104).unwrap();
    std::fs::remove_dir_all(&root).unwrap();

    assert!(matches!(after_old, PermissionPoll::Waiting));
    assert!(matches!(after_current, PermissionPoll::Closed));
}

#[test]
fn two_waiting_hooks_for_one_dialog_leave_the_answer_to_the_dialog_keys() {
    let root = std::env::temp_dir().join(format!("swarm-permission-two-{}", uuid::Uuid::now_v7()));
    let session = uuid::Uuid::now_v7().to_string();
    let screen = include_str!("../../tests/fixtures/screens/claude-waiting.txt");
    let prompt = crate::screen::prompt(screen).unwrap();
    add_permission_request(&root, &session, "worker", &payload(), 1000).unwrap();
    let one = permission_for_prompt(&root, &session, "worker", &prompt, 101).unwrap();
    assert!(one.is_some());
    // No hook can take the decision, so the answer goes as keys, not as an error.
    add_permission_request(&root, &session, "worker", &payload(), 1000).unwrap();
    let two = permission_for_prompt(&root, &session, "worker", &prompt, 101).unwrap();
    assert!(two.is_none());
    std::fs::remove_dir_all(&root).unwrap();
}
