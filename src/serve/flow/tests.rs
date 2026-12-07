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
