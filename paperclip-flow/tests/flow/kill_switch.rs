use super::*;

#[test]
fn stop_repairs_unreadable_flags_and_treats_legacy_flags_as_paused() {
    let state = State::configured();
    let flag = state.path().join("stopped.json");
    fs::write(&flag, br#"{"at_unix_secs":1}"#).unwrap();
    let clock = paperclip_flow::page::Clock::now().unwrap();
    let view = paperclip_flow::page::snapshot(state.path(), clock);
    assert_eq!(view["stopped"]["paperclip_paused"], true);

    fs::write(&flag, "{").unwrap();
    paperclip_flow::killswitch::stop(state.path()).unwrap();
    let repaired: Value = serde_json::from_slice(&fs::read(flag).unwrap()).unwrap();
    assert_eq!(repaired["paperclip_paused"], true);
    assert!(repaired["at_unix_secs"].is_u64());
}

#[test]
fn turn_on_clears_a_paused_flag_without_a_configured_company() {
    let state = State::configured();
    let flag = state.path().join("stopped.json");
    fs::write(&flag, br#"{"at_unix_secs":1}"#).unwrap();
    let on = watchdog(&state).arg("turn-on").output().unwrap();

    assert!(
        on.status.success(),
        "{}",
        String::from_utf8_lossy(&on.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&on.stdout).trim(),
        "Paperclip resume skipped: no company configured"
    );
    assert!(!flag.exists());
}

#[test]
fn turn_on_keeps_the_paused_flag_when_the_configured_company_has_no_board_key() {
    use std::os::unix::fs::PermissionsExt;

    let state = State::configured();
    let api = Api::new();
    state.set_config(|config| {
        config["paperclip_api_url"] = json!(api.url);
        config["company_id"] = json!("flow-company");
    });
    let flag = state.path().join("stopped.json");
    fs::write(&flag, br#"{"at_unix_secs":1,"paperclip_paused":true}"#).unwrap();

    let security = state.path().join("fake-security");
    fs::write(&security, "#!/bin/sh\nexit 44\n").unwrap();
    fs::set_permissions(&security, fs::Permissions::from_mode(0o700)).unwrap();

    let mut on = Running(
        watchdog(&state)
            .arg("turn-on")
            .env("SWARM_SECURITY_CMD", security)
            .spawn()
            .unwrap(),
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    let (mut stream, request) = accept_request(&api.listener, deadline);
    assert_eq!(request.line, "GET /api/health HTTP/1.1");
    send_response(
        &mut stream,
        "200 OK",
        r#"{"deploymentMode":"authenticated"}"#,
    );

    assert!(!until(deadline, || on.0.try_wait().unwrap()).success());
    assert!(flag.exists());
}

#[test]
fn stop_reports_wrongly_typed_company_settings_but_stays_stopped() {
    let state = State::configured();
    state.set_config(|config| config["company_id"] = json!(17));

    let error = paperclip_flow::killswitch::stop(state.path())
        .err()
        .unwrap();
    assert_eq!(error.to_string(), "invalid flow configuration");
    assert!(runfile::is_stopped(state.path()));
}

fn launch_work(state: &State, api: &Api, run_id: &str, command: &str) -> (Running, i32) {
    let wrapper = Running(
        wrap(state, api, run_id, "10")
            .args(shell(command))
            .spawn()
            .unwrap(),
    );

    let pid = until(Instant::now() + Duration::from_secs(1), || {
        fs::read_to_string(state.path().join(format!("{run_id}.pid")))
            .ok()?
            .trim()
            .parse()
            .ok()
    });
    (wrapper, pid)
}

#[test]
fn stop_settles_two_verified_runs() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(8);

    let run = |id: &str| {
        let command = format!(
            "trap 'touch {id}.term; for t in 1 2 3 4; do [ ! -f release ] || exit 0; /bin/sleep 1; done; exit 0' TERM; echo $$ > {id}.pid; /bin/sleep 4"
        );
        launch_work(&state, &api, id, &command)
    };
    let (mut first, first_pid) = run("first");
    let (mut second, second_pid) = run("second");
    needs::upsert(
        state.path(),
        needs::Entry::new(ISSUE, "second", needs::SOURCE_CLOSED, "source canceled", 1),
    )
    .unwrap();

    let mut stop = Running(
        watchdog(&state)
            .arg("stop")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    until(Instant::now() + Duration::from_secs(2), || {
        (state.path().join("first.term").exists() && state.path().join("second.term").exists())
            .then_some(())
    });
    let id = "second:source_closed";
    assert!(matches!(
        needs::set_handled(state.path(), id, true, 2),
        Err(needs::HandledError::StopClaimed)
    ));
    fs::write(state.path().join("release"), "").unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    assert!(until(deadline, || stop.0.try_wait().unwrap()).success());
    let report: Value = serde_json::from_reader(stop.0.stdout.take().unwrap()).unwrap();
    assert_eq!(report["groups_stopped"], json!(["first", "second"]));
    assert_eq!(report["not_proved"], json!([]));
    assert_eq!(report["pause"], "not_sent");
    until(deadline, || first.0.try_wait().unwrap());
    until(deadline, || second.0.try_wait().unwrap());
    assert_stopped(&[first_pid, second_pid]);

    let flag: Value =
        serde_json::from_slice(&fs::read(state.path().join("stopped.json")).unwrap()).unwrap();
    assert_eq!(flag["paperclip_paused"], false);
    let needs = needs::list(state.path()).unwrap();
    for run_id in ["first", "second"] {
        assert_eq!(settled_run(&state, run_id)["settled"]["outcome"], "stopped");
        let id = format!("{run_id}:stopped");
        assert_eq!(needs.iter().filter(|entry| entry["id"] == id).count(), 1);
    }

    needs::set_handled(state.path(), id, true, 3).unwrap();
    assert!(
        needs::list(state.path())
            .unwrap()
            .iter()
            .any(|entry| { entry["id"] == id && entry["handled_unix_secs"] == 3 })
    );
    requests.join().unwrap();
}

#[test]
fn stop_run_answers_the_open_source_close_without_stopping_flow() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);
    let (mut wrapper, pid) =
        launch_work(&state, &api, "one", "echo $$ > one.pid; exec /bin/sleep 1");
    needs::upsert(
        state.path(),
        needs::Entry::new(ISSUE, "one", "source_closed", "source canceled", 1),
    )
    .unwrap();

    paperclip_flow::killswitch::stop_run(state.path(), "one").unwrap();
    until(Instant::now() + Duration::from_secs(1), || {
        wrapper.0.try_wait().unwrap()
    });
    assert_stopped(&[pid]);
    assert_eq!(settled_run(&state, "one")["settled"]["outcome"], "stopped");
    let entries = needs::list(state.path()).unwrap();
    assert!(
        entries
            .iter()
            .any(|entry| entry["id"] == "one:source_closed" && entry["handled_unix_secs"].is_u64())
    );
    assert!(!state.path().join("stopped.json").exists());
    requests.join().unwrap();
}

#[test]
fn stop_serializes_pause_with_turn_on_and_keeps_flag_until_resume() {
    let state = State::configured();
    let api = Api::new();
    state.set_config(|config| {
        config["paperclip_api_url"] = json!(api.url);
        config["company_id"] = json!("flow-company");
    });

    let accept = || accept_request(&api.listener, Instant::now() + Duration::from_millis(800));

    let health = || {
        let (mut stream, request) = accept();
        assert_eq!(request.line, "GET /api/health HTTP/1.1");
        send_response(
            &mut stream,
            "200 OK",
            r#"{"deploymentMode":"local_trusted"}"#,
        );
    };

    let change = |status| {
        let (stream, request) = accept();
        assert_eq!(request.line, "PATCH /api/companies/flow-company HTTP/1.1");
        assert_eq!(request.body, json!({"status": status}));
        stream
    };

    let start = |action| {
        Running(
            watchdog(&state)
                .arg(action)
                .stdout(Stdio::piped())
                .spawn()
                .unwrap(),
        )
    };

    let wait = |child: &mut Running| {
        until(Instant::now() + Duration::from_millis(800), || {
            child.0.try_wait().unwrap()
        })
    };

    let mut stop = start("stop");
    health();
    let mut pause = change("paused");

    let flag = state.path().join("stopped.json");
    let record: Value = serde_json::from_slice(&fs::read(&flag).unwrap()).unwrap();
    assert_eq!(record["paperclip_paused"], true);
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(state.path().join("kill-switch.lock"))
        .unwrap();
    assert!(matches!(lock.try_lock(), Err(fs::TryLockError::WouldBlock)));
    let mut turn_on = start("turn-on");

    send_response(
        &mut pause,
        "200 OK",
        r#"{"id":"flow-company","status":"paused"}"#,
    );

    health();
    let mut resume = change("active");
    send_response(&mut resume, "503 Service Unavailable", "{}");
    assert!(!wait(&mut turn_on).success());
    assert!(flag.is_file());
    assert!(wait(&mut stop).success());
    let report: Value = serde_json::from_reader(stop.0.stdout.take().unwrap()).unwrap();
    assert_eq!(report["pause"], "paused");

    let mut retry = start("turn-on");
    health();
    let mut resume = change("active");
    send_response(
        &mut resume,
        "200 OK",
        r#"{"id":"flow-company","status":"active"}"#,
    );
    assert!(wait(&mut retry).success());
    assert!(!flag.exists());
}
