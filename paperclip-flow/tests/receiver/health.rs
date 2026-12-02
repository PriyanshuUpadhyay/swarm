use super::*;

#[tokio::test]
async fn verified_linear_receipt_updates_only_the_configured_source() {
    let state = State::new();
    let path = state.path().join("sources.json");
    let mut initial: Value =
        serde_json::from_str(include_str!("../fixtures/state/sources.json")).unwrap();
    initial["linear"]["state"] = json!("listening");
    initial["linear"]["since_unix_secs"] = json!(23);
    initial["linear"]["last_event_unix_secs"] = Value::Null;
    initial["linear"]["future_field"] = json!("keep this");
    initial["slack"]["state"] = json!("not_set_up");
    initial["slack"]["last_error"] = Value::Null;
    fs::write(&path, initial.to_string()).unwrap();
    let (url, server) = receiver(&state).await;

    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), "wrong").await,
        401
    );
    let sources: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(sources["linear"]["state"], "listening");
    assert_eq!(sources["linear"]["since_unix_secs"], 23);
    assert!(sources["linear"]["last_event_unix_secs"].is_null());

    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), SECRET).await,
        200
    );
    let sources: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert_eq!(sources["linear"]["state"], "listening");
    assert_eq!(sources["linear"]["since_unix_secs"], 23);
    assert_eq!(sources["linear"]["future_field"], "keep this");
    assert!(sources["linear"]["last_event_unix_secs"].as_u64().unwrap() > 23);
    assert_eq!(sources["slack"], initial["slack"]);
    server.abort();
}
