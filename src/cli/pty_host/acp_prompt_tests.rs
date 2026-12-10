use super::*;

#[test]
fn single_and_write_in_elicitation_builds_prompt_and_reply() {
    let params = json!({
        "requestedSchema": {
            "type": "object",
            "properties": {
                "q1": {
                    "type": "string",
                    "title": "Have you authorized the link?",
                    "oneOf": [
                        {"const": "1", "title": "(Recommended) Done"},
                        {"const": "2", "title": "Skip"}
                    ]
                },
                "q1_other": {
                    "type": "string",
                    "title": "Other"
                }
            }
        }
    });
    let mut dialog = parse_elicitation(json!("1"), &params).unwrap();
    let prompt = dialog.to_prompt();
    assert_eq!(prompt.question, "Have you authorized the link?");
    assert_eq!(prompt.choices, ["(Recommended) Done", "Skip"]);
    assert!(prompt.input);
    assert!(!prompt.screen);

    // Stale id is refused without mutating state.
    assert!(dialog.apply_answer("deadbeef", Some(0), None).is_err());

    // Write-in answer maps to q1_other cleanly.
    let reply = dialog
        .apply_answer(&prompt.id, None, Some("Authorized in browser"))
        .unwrap()
        .unwrap();
    assert_eq!(
        reply["result"]["content"],
        json!({"q1_other": "Authorized in browser"})
    );
}

#[test]
fn multi_select_and_multi_question_step_through_in_order() {
    let params = json!({
        "requestedSchema": {
            "type": "object",
            "properties": {
                "q2": {
                    "type": "string",
                    "title": "Size?",
                    "oneOf": [
                        {"const": "1", "title": "Small"},
                        {"const": "2", "title": "Large"}
                    ]
                },
                "q1": {
                    "type": "array",
                    "title": "Pick fruits",
                    "items": {
                        "anyOf": [
                            {"const": "1", "title": "Apple"},
                            {"const": "2", "title": "Banana"},
                            {"const": "3", "title": "Cherry"}
                        ]
                    }
                },
                "q1_other": {"type": "string", "title": "Other"}
            }
        }
    });
    let mut dialog = parse_elicitation(json!("7"), &params).unwrap();
    let p1 = dialog.to_prompt();
    assert_eq!(p1.question, "Question 1/2: Pick fruits");
    assert_eq!(
        p1.choices,
        ["[ ] Apple", "[ ] Banana", "[ ] Cherry", "Submit"]
    );
    assert!(p1.multi_select);

    // Toggle Apple and Cherry, then Submit.
    assert!(
        dialog
            .apply_answer(&p1.id, Some(0), None)
            .unwrap()
            .is_none()
    );
    let p1b = dialog.to_prompt();
    assert_eq!(p1b.choices[0], "[x] Apple");
    assert!(
        dialog
            .apply_answer(&p1b.id, Some(2), None)
            .unwrap()
            .is_none()
    );
    let p1c = dialog.to_prompt();
    assert!(
        dialog
            .apply_answer(&p1c.id, Some(3), None)
            .unwrap()
            .is_none()
    );

    // Moves to question 2.
    let p2 = dialog.to_prompt();
    assert_eq!(p2.question, "Question 2/2: Size?");
    assert!(!p2.input);
    let reply = dialog.apply_answer(&p2.id, Some(1), None).unwrap().unwrap();
    assert_eq!(
        reply["result"]["content"],
        json!({"q1": ["1", "3"], "q2": "2"})
    );
}

#[test]
fn permission_request_formats_bash_command_and_selects_option() {
    let params = json!({
        "toolCall": {
            "name": "run_command",
            "title": "echo ok",
            "rawInput": {"CommandLine": "echo ok\nls -la"}
        },
        "options": [
            {"optionId": "allow", "name": "Allow", "kind": "allow_once"},
            {"optionId": "deny", "name": "Deny", "kind": "reject_once"}
        ]
    });
    let mut dialog = parse_permission(json!("9"), &params).unwrap();
    let prompt = dialog.to_prompt();
    assert_eq!(prompt.question, "Bash command\n│ echo ok\n│ ls -la");
    assert_eq!(prompt.choices, ["Allow", "Deny"]);
    assert!(!prompt.input);
    let reply = dialog
        .apply_answer(&prompt.id, Some(0), None)
        .unwrap()
        .unwrap();
    assert_eq!(
        reply["result"]["outcome"],
        json!({"outcome": "selected", "optionId": "allow"})
    );
}
