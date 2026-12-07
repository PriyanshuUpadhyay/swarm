use super::{HandledError, StopRunError, handled_error, stop_run_error};
use crate::serve::*;

#[test]
fn flow_pause_report_matches_the_page_wire_values() {
    let page = include_str!("../../../web/src/core/flow.ts");
    let union = page
        .lines()
        .find_map(|line| line.trim().strip_prefix("pause: "))
        .unwrap();
    let values: std::collections::BTreeSet<_> = union
        .trim_end_matches(';')
        .split(" | ")
        .map(|word| word.trim_matches('"'))
        .collect();

    assert_eq!(
        values,
        paperclip_flow::killswitch::Pause::WIRE_NAMES
            .iter()
            .copied()
            .collect()
    );
}

#[test]
fn flow_control_codes_match_the_page_wire_values() {
    let page = include_str!("../../../web/src/core/flow.ts");
    let (_, codes) = page.split_once("export const FLOW_ERROR = {\n").unwrap();
    let (codes, _) = codes.split_once("} as const;").unwrap();
    let mut page_codes: Vec<_> = codes
        .lines()
        .map(|line| line.split_once(": ").unwrap().1.trim_end_matches(','))
        .collect();
    page_codes.sort_unstable();

    let mut serve_codes: Vec<_> = super::ControlCode::ALL
        .iter()
        .map(|code| serde_json::to_string(code).unwrap())
        .collect();
    serve_codes.sort_unstable();

    assert_eq!(page_codes, serve_codes);
}

#[test]
fn flow_resolve_choices_match_the_page_wire_values() {
    let page = include_str!("../../../web/src/core/flow.ts");
    let (_, choices) = page.split_once("export type ResolveOffer =\n").unwrap();
    let (choices, _) = choices.split_once("export type ResolveChoice").unwrap();
    let page_choices: std::collections::BTreeSet<_> = choices
        .lines()
        .filter_map(|line| line.trim().strip_prefix("| { choice: \""))
        .map(|choice| choice.split_once('"').unwrap().0)
        .filter(|choice| *choice != "none")
        .collect();

    assert_eq!(
        page_choices,
        paperclip_flow::resolve::Choice::WIRE_NAMES
            .iter()
            .copied()
            .collect()
    );
}

#[test]
fn flow_unproved_group_stop_has_a_distinct_conflict_code() {
    let super::ControlError::Reply(ApiError {
        status,
        body: Json(body),
    }) = stop_run_error(StopRunError::NotProved)
    else {
        panic!("expected a conflict reply");
    };
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["code"], "stop_not_proved");
}

#[test]
fn flow_handled_lock_timeout_response_tells_the_client_when_to_retry() {
    let response = handled_error(HandledError::LockTimeout).into_response();
    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(response.headers()[header::RETRY_AFTER], "1");
}

#[tokio::test]
async fn flow_setup_writes_only_its_field_and_keeps_the_rest() {
    let fixture = crate::serve::test_support::Fixture::new();
    let state = fixture.app.root.join("flow");
    std::fs::create_dir_all(&state).unwrap();
    let config = json!({"project_id": "p", "repo": "o/r", "base_branch": "main",
        "paperclip_web_url": "http://127.0.0.1:1", "tree_task_limit": 12, "owner_note": "kept"});
    std::fs::write(state.join("config.json"), config.to_string()).unwrap();

    let body = json!({"step": "proxy", "agent_api_url": "http://127.0.0.1:39020"});
    let _ = crate::serve::test_support::post_route(&fixture.app, "/api/flow/setup", body)
        .await
        .unwrap();
    let saved: Value =
        serde_json::from_slice(&std::fs::read(state.join("config.json")).unwrap()).unwrap();
    assert_eq!(saved["agent_api_url"], "http://127.0.0.1:39020");
    assert_eq!(saved["owner_note"], "kept");

    let bad = json!({"step": "proxy", "agent_api_url": "http://203.0.113.5:39020"});
    let refused = crate::serve::test_support::post_route(&fixture.app, "/api/flow/setup", bad)
        .await
        .unwrap_err();
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn flow_setup_keeps_a_secret_out_of_the_error_log() {
    const TOKEN: &str = "xapp-made-up-secret-4321";
    let fixture = crate::serve::test_support::Fixture::new();
    // A bad workspace ID: the step fails before Keychain, and the error is logged.
    let body = json!({"step": "slack", "workspace_id": "bad id", "channel_ids": ["C1"],
        "app_token": TOKEN});

    let refused = crate::serve::test_support::post_route(&fixture.app, "/api/flow/setup", body)
        .await
        .unwrap_err();
    assert_eq!(refused.status, StatusCode::BAD_REQUEST);
    let log = std::fs::read_to_string(fixture.app.root.join("errors.jsonl")).unwrap();
    assert!(
        log.contains("/api/flow/setup") && !log.contains(TOKEN),
        "{log}"
    );
}

#[test]
fn flow_setup_step_names_are_the_request_tags() {
    for step in paperclip_flow::setup::POST_STEPS {
        let parsed = serde_json::from_value::<super::owner::SetupRequest>(json!({"step": step}));
        let unknown = parsed
            .err()
            .is_some_and(|error| error.to_string().contains("unknown variant"));
        assert!(!unknown, "{step}");
    }
}

#[tokio::test]
async fn flow_push_answer_starts_the_watchdog_once() {
    use std::os::unix::fs::PermissionsExt;
    let fixture = crate::serve::test_support::Fixture::new();
    let state = fixture.app.root.join("flow");
    let bin = fixture.app.root.join("flow-bin/bin");
    std::fs::create_dir_all(&bin).unwrap();

    // The stand-in takes the claim over as flow-watchdog does, so serve's end check leaves it.
    let watchdog = bin.join("flow-watchdog");
    std::fs::write(
        &watchdog,
        r#"#!/bin/sh
f="$2/push-answers/$4.json"
printf '{"approve":true,"state":"pushing","at_unix_secs":%s,"pid":%s,"error":null}' "$(date +%s)" "$$" > "$f.tmp"
mv "$f.tmp" "$f"
"#,
    )
    .unwrap();
    std::fs::set_permissions(&watchdog, std::fs::Permissions::from_mode(0o700)).unwrap();

    paperclip_flow::needs::upsert(
        &state,
        paperclip_flow::needs::Entry::new("issue", "r1", paperclip_flow::needs::CI_CHANGE, "CI", 1),
    )
    .unwrap();

    let body = json!({"run_id": "r1", "approve": true});
    let answered =
        crate::serve::test_support::post_route(&fixture.app, "/api/flow/push", body.clone())
            .await
            .unwrap();
    assert_eq!(answered.0["needs"][0]["push"]["state"], "pushing");
    let again = crate::serve::test_support::post_route(&fixture.app, "/api/flow/push", body)
        .await
        .unwrap_err();
    assert_eq!(again.status, StatusCode::CONFLICT);
    assert_eq!(again.body["code"], "push_running");
}
