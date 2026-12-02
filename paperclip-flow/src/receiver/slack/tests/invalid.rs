use super::*;

#[tokio::test]
async fn missing_slack_event_id_is_acknowledged_without_trusting_fields() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let socket_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let socket_addr = socket_listener.local_addr().unwrap();
    let state = StateDir::new(addr.port());
    fs::write(
        state.0.join("receiver.json"),
        include_bytes!("../../../../tests/fixtures/state/receiver.json"),
    )
    .unwrap();
    let app = Router::new().route(
        "/api/apps.connections.open",
        post(move || async move {
            json!({"ok":true,"url":format!("ws://{socket_addr}/fake")}).to_string()
        }),
    );
    let http = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let socket = tokio::spawn(async move {
        let (stream, _) = socket_listener.accept().await.unwrap();
        let mut ws = accept_async(stream).await.unwrap();
        ws.send(Message::Text(r#"{"type":"hello"}"#.into()))
            .await
            .unwrap();
        let event = json!({"type":"message","channel":"CEXAMPLE","user":"UNTRUSTED","ts":ROOT_TS,"thread_ts":"1718199999.001200","text":"untrusted body"});
        let mut bad = envelope("invalid", "ignored", event.clone());
        bad["payload"].as_object_mut().unwrap().remove("event_id");
        let good = envelope("valid", "EvValid", event);
        for (frame, expected) in [(bad, "invalid"), (good, "valid")] {
            ws.send(Message::Text(frame.to_string().into()))
                .await
                .unwrap();
            let ack = ws.next().await.unwrap().unwrap();
            assert_eq!(
                serde_json::from_str::<Value>(ack.to_text().unwrap()).unwrap(),
                json!({"envelope_id":expected})
            );
        }
        ws.send(Message::Text(
            r#"{"type":"disconnect","reason":"refresh_requested"}"#.into(),
        ))
        .await
        .unwrap();
    });
    let receiver = Receiver::open(&state.0, || {
        Ok(Credentials {
            slack_app_token: Some(TOKEN.into()),
            ..Default::default()
        })
    })
    .unwrap();
    timeout(
        Duration::from_secs(1),
        run_once(
            &receiver,
            receiver.config.slack.as_ref().unwrap(),
            TOKEN,
            &trigger::http_client().unwrap(),
            &Peer {
                open_url: &format!("http://{addr}/api/apps.connections.open"),
                valid_socket: |url| url.scheme() == "ws" && url.host_str() == Some("127.0.0.1"),
            },
        ),
    )
    .await
    .unwrap()
    .unwrap();
    timeout(Duration::from_secs(1), socket)
        .await
        .unwrap()
        .unwrap();
    let text = fs::read_to_string(state.0.join("events.jsonl")).unwrap();
    let events: Vec<Value> = text
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0]["result"], "filtered");
    assert_eq!(events[0]["verified"], false);
    for key in ["delivery_id", "filter", "item_key", "sender", "action"] {
        assert!(events[0][key].is_null(), "copied untrusted field {key}");
    }
    assert_eq!(events[1]["delivery_id"], "EvValid");
    assert_eq!(events[1]["verified"], true);
    assert!(!text.contains("untrusted body"));
    http.abort();
}
