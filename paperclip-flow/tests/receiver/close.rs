use super::*;

const CLOSE_DELIVERY: &str = "3bc23261-c067-4a2c-922e-ba33c2412210";

fn working_run(state: &State) {
    let mut record: Value =
        serde_json::from_str(include_str!("../fixtures/state/runs/run-working.json")).unwrap();
    record["issue_id"] = json!("paperclip-issue");
    let runs = state.path().join("runs");
    fs::create_dir(&runs).unwrap();
    fs::write(runs.join("run-working.json"), record.to_string()).unwrap();
}

fn canceled() -> Value {
    let mut body = issue("example-team");
    body["action"] = json!("update");
    body["data"]["labelIds"] = json!([]);
    body["data"]["stateId"] = json!("example-canceled");
    body["updatedFrom"] = json!({"stateId":"example-open"});
    body
}

#[tokio::test]
async fn cancellation_without_the_start_label_marks_the_bound_working_run() {
    let state = State::new();
    working_run(&state);
    let (calls, peer) = wake::trigger(&state).await;
    let (url, server) = receiver_with_bearer(&state, Some(wake::BEARER)).await;
    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), SECRET).await,
        200
    );

    let mut edit = canceled();
    edit["data"]["stateId"] = json!("example-open");
    edit["updatedFrom"] = json!({"title":"not stored"});
    assert_eq!(deliver(&url, OTHER_DELIVERY, &edit, SECRET).await, 200);
    assert_eq!(
        deliver(&url, CLOSE_DELIVERY, &canceled(), SECRET).await,
        200
    );

    let events = state.events();
    let needs = paperclip_flow::needs::list(state.path()).unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    assert_eq!(events[2]["action"], "edited");
    assert_eq!(events[2]["result"], "added_to_run");
    assert_eq!(events[3]["action"], "canceled");
    assert_eq!(events[3]["result"], "added_to_run");
    assert_eq!(events[3]["routine_run_id"], "routine-run");
    assert_eq!(needs.len(), 1);
    assert_eq!(needs[0]["id"], "run-working:source_closed");
    assert_eq!(needs[0]["issue_id"], "paperclip-issue");
    assert!(state.path().join("runs/run-working.json").is_file());
    assert!(!state.path().join("stopped.json").exists());
    server.abort();
    peer.abort();
}

#[tokio::test]
async fn a_needs_write_failure_does_not_finish_the_close_delivery() {
    let state = State::new();
    working_run(&state);
    let (calls, peer) = wake::trigger(&state).await;
    let (url, server) = receiver_with_bearer(&state, Some(wake::BEARER)).await;
    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), SECRET).await,
        200
    );

    fs::write(state.path().join("needs-you.json"), b"{}").unwrap();
    assert_eq!(
        deliver(&url, CLOSE_DELIVERY, &canceled(), SECRET).await,
        503
    );

    assert_eq!(state.events().len(), 2);
    assert_eq!(calls.load(Ordering::Relaxed), 1);
    server.abort();
    peer.abort();
}
