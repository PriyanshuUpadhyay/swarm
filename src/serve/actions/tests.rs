//! Tests for server actions.

use super::*;
use crate::serve::test_support::*;

macro_rules! target_route_test {
    ($name:ident, $route:literal, $extra:expr, $args:literal) => {
        #[tokio::test]
        async fn $name() {
            let fixture = action_fixture();
            let mut body = json!({"session": fixture.session, "agent": "chair"});
            for (key, value) in $extra.as_object().unwrap() { body[key] = value.clone(); }
            let before = fixture.app.hub.lock().unwrap().version;
            assert_eq!(call_action(&fixture, $route, body.clone()).await.unwrap().0, json!({"ok": true}));
            assert!(fixture.app.hub.lock().unwrap().version > before);
            let calls = action_calls(&fixture);
            let expected = format!("tmux-swarm|{}|orchestrator|{}|{}", fixture.session,
                env!("CARGO_MANIFEST_DIR"), $args);
            assert!(calls.contains(&expected), "{calls}");
            body["session"] = json!("unknown");
            assert_eq!(call_action(&fixture, $route, body.clone()).await.unwrap_err().status, StatusCode::NOT_FOUND);
            body["session"] = json!(fixture.session);
            body["agent"] = json!("unknown");
            assert_eq!(call_action(&fixture, $route, body).await.unwrap_err().status, StatusCode::NOT_FOUND);
            assert_eq!(call_action(&fixture, $route, json!({})).await.unwrap_err().status, StatusCode::BAD_REQUEST);
            assert_eq!(action_calls(&fixture), calls);
        }
    };
}

target_route_test!(
    send_route,
    "/api/chat/send",
    json!({"text": "hello ' $()\nworld"}),
    "type orchestrator"
);
target_route_test!(
    interrupt_route,
    "/api/chat/interrupt",
    json!({}),
    "interrupt orchestrator"
);
target_route_test!(
    answer_route,
    "/api/chat/answer",
    json!({"prompt_id": "prompt", "choice": 1}),
    "answer orchestrator prompt 1"
);
target_route_test!(
    close_route,
    "/api/agent/close",
    json!({}),
    "close --now orchestrator"
);

macro_rules! session_route_test {
    ($name:ident, $route:literal, $verb:literal) => {
        #[tokio::test]
        async fn $name() {
            let fixture = action_fixture();
            assert_eq!(call_action(&fixture, $route, json!({"ids": [fixture.session]})).await.unwrap().0, json!({"ok": true}));
            let calls = action_calls(&fixture);
            assert!(calls.contains(&format!("session {} {}", $verb, fixture.session)));
            assert_eq!(call_action(&fixture, $route, json!({"ids": [fixture.session, "unknown"]})).await.unwrap_err().status, StatusCode::NOT_FOUND);
            for bad in [json!({}), json!({"ids": []}), json!({"ids": [1]})] {
                assert_eq!(call_action(&fixture, $route, bad).await.unwrap_err().status, StatusCode::BAD_REQUEST);
            }
            assert_eq!(action_calls(&fixture), calls);
        }
    };
}

session_route_test!(archive_route, "/api/sessions/archive", "archive");
session_route_test!(unarchive_route, "/api/sessions/unarchive", "unarchive");

#[test]
fn archive_batch_shares_lanes_with_flow_resume_only_for_its_targets() {
    let resume = |id: &str, archived: bool| {
        let body = json!({"session": id, "flow_archived": archived});
        Action::Resume(decode(body).unwrap()).lanes().0
    };

    for change in [Action::Archive, Action::Unarchive] {
        let batch = change(SessionAction {
            ids: vec!["first".into(), "second".into()],
        });
        let (lanes, _) = batch.lanes();
        assert!(!lanes.is_disjoint(&resume("first", true)));
        assert!(!lanes.is_disjoint(&resume("second", false)));
        assert!(lanes.is_disjoint(&resume("unrelated", false)));
    }
}

#[tokio::test]
async fn archived_sessions_route_filters_active_rows() {
    let fixture = action_fixture();
    let before = fixture.app.hub.lock().unwrap().version;
    let value = archived_sessions(State(fixture.app.clone()))
        .await
        .unwrap()
        .0;
    assert_eq!(
        value,
        json!({"ok": true, "sessions": [{"id": "archived", "archivedAt": 42}]})
    );
    assert!(action_calls(&fixture).ends_with("|sessions --json --archived\n"));
    assert_eq!(fixture.app.hub.lock().unwrap().version, before);
}

#[tokio::test]
async fn invalid_values_fail_before_a_cli_call_and_send_preserves_stdin() {
    let fixture = action_fixture();
    for (route, fields) in [
        ("/api/chat/send", json!({"text": "  "})),
        ("/api/chat/answer", json!({"prompt_id": "p", "choice": -1})),
        ("/api/chat/answer", json!({"prompt_id": "", "choice": 0})),
        (
            "/api/chat/interrupt",
            json!({"env": {"SWARM_ADAPTER": "bad"}}),
        ),
    ] {
        let mut body = json!({"session": fixture.session, "agent": "worker"});
        for (key, value) in fields.as_object().unwrap() {
            body[key] = value.clone();
        }
        assert_eq!(
            call_action(&fixture, route, body).await.unwrap_err().status,
            StatusCode::BAD_REQUEST
        );
    }
    assert_eq!(
        call_action(
            &fixture,
            "/api/chat/interrupt",
            json!([fixture.session, "chair"])
        )
        .await
        .unwrap_err()
        .status,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(action_calls(&fixture), "");
    let text = "hello ' $()\nworld";
    let _ = call_action(
        &fixture,
        "/api/chat/send",
        json!({"session": fixture.session, "agent": "worker", "text": text}),
    )
    .await
    .unwrap();
    assert_eq!(
        std::fs::read_to_string(fixture.app.root.parent().unwrap().join("text")).unwrap(),
        text
    );
}
