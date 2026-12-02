use super::*;
use std::{future::pending, io};

#[tokio::test]
async fn receiver_checks_keychain_credentials_for_each_source() {
    use common::Running;
    use std::{os::unix::fs::PermissionsExt, process::Command};
    use tokio::time::{Instant, sleep};

    let wait_for = |state: State, bearer: bool| async move {
        let script = state.path().join("fake-security");
        let status = if bearer {
            "printf '%s\\n' made-up-trigger"
        } else {
            "exit 44"
        };

        fs::write(
            &script,
            format!(
                "#!/bin/sh\n[ \"$1:$2:$4\" = find-generic-password:-s:-w ] || exit 98\ncase \"$3\" in\n  swarm-flow-linear-secret) printf '%s\\n' {SECRET} ;;\n  swarm-flow-slack-app-token) exit 1 ;;\n  swarm-flow-trigger-bearer) {status} ;;\n  *) exit 99 ;;\nesac\n"
            ),
        )
        .unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();

        drop(occupy_linear_port(&state).await);
        let mut receiver = Running(
            Command::new(env!("CARGO_BIN_EXE_flow-receiver"))
                .args(["--state-dir"])
                .arg(state.path())
                .env("SWARM_SECURITY_CMD", &script)
                .spawn()
                .unwrap(),
        );

        let deadline = Instant::now() + Duration::from_millis(800);
        let path = state.path().join("sources.json");
        loop {
            if let Some(sources) = fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
                && sources["slack"]["last_error"] == "credential unreadable"
                && sources["linear"]["state"] == if bearer { "listening" } else { "not_set_up" }
            {
                assert_eq!(sources["slack"]["state"], "not_set_up");
                return;
            }

            assert!(receiver.0.try_wait().unwrap().is_none());
            assert!(
                Instant::now() < deadline,
                "unexpected sources: {:?}",
                fs::read_to_string(&path)
            );
            sleep(Duration::from_millis(5)).await;
        }
    };

    wait_for(State::new(), true).await;
    wait_for(State::new(), false).await;
}

#[tokio::test]
async fn linear_listener_stops_and_reports_down_after_the_writer_fails() {
    let state = State::new();
    let receiver = Receiver::open(state.path(), || {
        Ok(Credentials {
            linear_secret: Some(SECRET.into()),
            trigger_bearer: Some(wake::BEARER.into()),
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
            trigger_bearer: Some(wake::BEARER.into()),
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
