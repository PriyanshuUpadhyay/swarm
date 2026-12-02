use super::*;
use std::{
    io,
    process::{Child, Command, Stdio},
};

#[tokio::test]
async fn shared_receiver_example_can_accept_linear_events() {
    let state = State::new();
    fs::write(
        state.path().join("receiver.json"),
        include_bytes!("../fixtures/state/receiver.json"),
    )
    .unwrap();
    let (url, server) = receiver(&state).await;

    assert_eq!(
        deliver(&url, DELIVERY, &issue("example-team"), SECRET).await,
        200
    );
    assert_eq!(state.events()[0]["filter"], "pass");
    server.abort();
}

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
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_millis(800))
        .build()
        .unwrap()
        .post(url)
        .send()
        .await?;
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

struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

#[tokio::test]
async fn binary_reports_down_if_configured_linear_port_is_occupied() {
    let state = State::new();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config_path = state.path().join("receiver.json");
    let mut config: Value = serde_json::from_slice(&fs::read(&config_path).unwrap()).unwrap();
    config["listen"] = json!(listener.local_addr().unwrap().to_string());
    fs::write(config_path, config.to_string()).unwrap();

    let mut child = Running(
        Command::new(env!("CARGO_BIN_EXE_flow-receiver"))
            .arg("--state-dir")
            .arg(state.path())
            .env("TOKIO_WORKER_THREADS", "1")
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let exit = tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            if let Some(status) = child.0.try_wait().unwrap() {
                break status;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("receiver did not exit when the port was occupied");

    assert_eq!(exit.code(), Some(1));
    let sources: Value =
        serde_json::from_slice(&fs::read(state.path().join("sources.json")).unwrap()).unwrap();
    assert_eq!(sources["linear"]["state"], "down");
    assert!(sources["linear"]["last_error"].is_string());
}
