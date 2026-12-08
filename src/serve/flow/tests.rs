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
    let absolute = format!("http://127.0.0.1:{}/api/flow/setup", fixture.app.port);
    // The Slack body fails before Keychain (no routine is set up), a list field given a string
    // fails in serde, whose text quotes the value, and an absolute-form target reaches the same
    // handler.
    let bad_id = json!({"step": "slack", "workspace_id": "bad id", "channel_ids": ["C1"],
        "app_token": TOKEN});
    let wrong_type = json!({"step": "slack", "workspace_id": "w", "channel_ids": TOKEN,
        "app_token": "x"});

    for (route, body) in [
        ("/api/flow/setup", bad_id.clone()),
        (absolute.as_str(), bad_id),
        ("/api/flow/setup", wrong_type),
    ] {
        let refused = crate::serve::test_support::post_route(&fixture.app, route, body)
            .await
            .unwrap_err();
        assert!(refused.status.is_client_error(), "{route}");
        assert!(!refused.body.to_string().contains(TOKEN), "{route}");
    }

    // A handler with axum's own rejection answers serde's text, which quotes the wrong-typed
    // secret; only the log's rule for secret routes keeps that reply out.
    #[derive(serde::Deserialize)]
    struct Key {
        #[serde(rename = "value")]
        _value: Vec<String>,
    }

    async fn send(
        mut router: impl axum::ServiceExt<Request, Response = Response, Error = Infallible>,
        request: Request,
    ) -> Response {
        router.call(request).await.unwrap()
    }

    let quoting = Router::new()
        .route("/api/keys", post(|_: Json<Key>| async {}))
        .layer(middleware::from_fn_with_state(fixture.app.clone(), guard));

    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/keys")
        .header(header::HOST, format!("127.0.0.1:{}", fixture.app.port))
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", fixture.app.token),
        )
        .header(header::CONTENT_TYPE, "application/json")
        .body(HttpBody::from(json!({"value": TOKEN}).to_string()))
        .unwrap();

    let (parts, reply) = send(quoting, request).await.into_parts();
    let reply = axum::body::to_bytes(reply, usize::MAX).await.unwrap();
    assert!(parts.status.is_client_error());
    assert!(String::from_utf8_lossy(&reply).contains(TOKEN));

    let log = std::fs::read_to_string(fixture.app.root.join("errors.jsonl")).unwrap();
    assert_eq!(log.lines().count(), 4, "{log}");
    assert!(!log.contains(TOKEN), "{log}");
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
    // It reads the state folder and the run from the places that the next test pins.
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

#[test]
fn flow_push_passes_the_state_folder_the_answer_and_the_run() {
    let state = std::path::Path::new("/state");
    let args = |approve| {
        super::owner::watchdog_command(std::path::Path::new("/bin/w"), state, approve, "r1")
            .get_args()
            .map(|arg| arg.to_str().unwrap().to_owned())
            .collect::<Vec<_>>()
    };

    assert_eq!(args(true), ["--state-dir", "/state", "approve-push", "r1"]);
    assert_eq!(args(false), ["--state-dir", "/state", "refuse-push", "r1"]);
}
