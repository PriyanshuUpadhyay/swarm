use super::*;
use std::{future::pending, io};

#[tokio::test]
async fn linear_listener_stops_and_reports_down_after_the_writer_fails() {
    let state = State::new();
    let receiver = Receiver::open(state.path(), || {
        Ok(Credentials {
            linear_secret: Some(SECRET.into()),
            ..Default::default()
        })
    })
    .unwrap();
    fs::create_dir(state.path().join("events.jsonl")).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/linear", listener.local_addr().unwrap());
    let server = tokio::spawn(receiver.serve_linear(listener));

    let _ = tokio::join!(deliver_after_failure(&url), async {
        let result = tokio::time::timeout(Duration::from_millis(800), server)
            .await
            .expect("listener remained up without its writer")
            .unwrap();
        assert!(result.is_err());
    });

    let sources: Value =
        serde_json::from_slice(&fs::read(state.path().join("sources.json")).unwrap()).unwrap();
    assert_eq!(sources["linear"]["state"], "down");
    assert!(sources["linear"]["last_error"].is_string());
}

async fn deliver_after_failure(url: &str) -> Result<(), reqwest::Error> {
    client(Duration::from_millis(800)).post(url).send().await?;
    Ok(())
}

#[tokio::test]
async fn only_one_receiver_may_open_a_state_directory() {
    let state = State::new();
    let first = Receiver::open(state.path(), || Ok(Credentials::default())).unwrap();
    assert!(matches!(
        Receiver::open(state.path(), || Ok(Credentials::default())),
        Err(error) if error.kind() == io::ErrorKind::TimedOut
    ));
    drop(first);
}

async fn occupy_linear_port(state: &State) -> TcpListener {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config_path = state.path().join("receiver.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    config["listen"] = json!(listener.local_addr().unwrap().to_string());
    fs::write(config_path, config.to_string()).unwrap();
    listener
}

#[tokio::test]
async fn occupied_port_does_not_stop_receiver_without_linear() {
    let state = State::new();
    let _occupied = occupy_linear_port(&state).await;
    let receiver = Receiver::open(state.path(), || Ok(Credentials::default())).unwrap();

    let serve = receiver.serve(pending());
    tokio::time::timeout(Duration::from_millis(100), serve)
        .await
        .expect_err("a port without a configured Linear source must not stop the receiver");
    let sources: Value =
        serde_json::from_slice(&fs::read(state.path().join("sources.json")).unwrap()).unwrap();
    assert_eq!(sources["linear"]["state"], "not_set_up");
    assert!(sources["linear"]["last_error"].is_null());
}

#[tokio::test]
async fn occupied_port_reports_configured_linear_down() {
    let state = State::new();
    let _occupied = occupy_linear_port(&state).await;
    let receiver = Receiver::open(state.path(), || {
        Ok(Credentials {
            linear_secret: Some(SECRET.into()),
            ..Default::default()
        })
    })
    .unwrap();

    let error = tokio::time::timeout(Duration::from_millis(800), receiver.serve(pending()))
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::AddrInUse);
    let sources: Value =
        serde_json::from_slice(&fs::read(state.path().join("sources.json")).unwrap()).unwrap();
    assert_eq!(sources["linear"]["state"], "down");
    assert!(sources["linear"]["last_error"].is_string());
}
