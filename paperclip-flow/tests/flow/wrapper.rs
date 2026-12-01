use super::*;

#[test]
fn wrap_time_limit() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = Running(
        wrap(&state, &api, "timed", "1")
            .args(shell(&live_tree()))
            .spawn()
            .unwrap(),
    );

    let pids = pids(&state);
    assert_eq!(wrapper.wait().code(), Some(1));
    assert_stopped(&pids);
    assert_settlement(requests.join().unwrap(), issue::BLOCKED);
    assert!(needs::list(state.path()).unwrap().is_empty());
}

#[test]
fn wrap_admission_fails_closed() {
    for (run_id, config, stopped, issue_get, kind) in [
        ("no-project", None, false, Some(ISSUE), "no_project"),
        (
            "wrong-project",
            Some("other"),
            false,
            Some(ISSUE),
            "no_project",
        ),
        ("run-read-fails", Some(PROJECT), false, None, "api_failed"),
        (
            "issue-read-fails",
            Some(PROJECT),
            false,
            Some("unreadable-issue"),
            "api_failed",
        ),
        ("stopped", Some(PROJECT), true, Some(ISSUE), "not_started"),
    ] {
        let state = State::new();
        if let Some(config) = config {
            state.write_config(config);
        }
        if stopped {
            fs::write(state.path().join("stopped.json"), "unreadable JSON").unwrap();
        }
        let api = Api::new();
        let requests = api.serve(if issue_get.is_some() { 2 } else { 1 });
        let mut wrapper = Running(
            wrap(&state, &api, run_id, "5")
                .env("PAPERCLIP_TASK_ID", "not-the-run-issue")
                .args(shell(&mark_started()))
                .spawn()
                .unwrap(),
        );

        assert_eq!(wrapper.wait().code(), Some(1));
        assert!(!state.path().join(STARTED).exists());
        let requests = requests.join().unwrap();
        assert_eq!(
            requests[0].line,
            format!("GET /api/heartbeat-runs/{run_id} HTTP/1.1")
        );
        if let Some(id) = issue_get {
            assert_eq!(requests[1].line, format!("GET /api/issues/{id} HTTP/1.1"));
        }
        assert_eq!(
            api.listener.accept().unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
        let run = settled_run(&state, run_id);
        assert_eq!(run["issue_id"], json!(issue_get));
        assert_eq!(
            run["project_id"],
            json!(issue_get.filter(|id| *id == ISSUE).map(|_| PROJECT))
        );
        assert_eq!(run["settled"]["outcome"], "not_started");
        for field in ["pgid", "wrapper_pid", "workspace", "cmd_started_unix_secs"] {
            assert!(run.get(field).unwrap().is_null());
        }
        assert_eq!(needs::list(state.path()).unwrap()[0]["kind"], kind);
    }
}

#[test]
fn wrap_exit_zero() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);

    let mut wrapper = Running(
        wrap(&state, &api, "success", "5")
            .args(shell(&format!(
                "test -n \"${}\" && echo started >> {STARTS_FILE}",
                adapter_env::API_KEY
            )))
            .spawn()
            .unwrap(),
    );

    assert!(wrapper.wait().success());
    assert_eq!(
        fs::read_to_string(state.path().join(STARTS_FILE)).unwrap(),
        "started\n"
    );
    assert_settlement(requests.join().unwrap(), issue::DONE);
}

#[test]
fn wrap_exit_zero_stops_background_member() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);

    let run = "background";
    let pid_file = state.path().join("background-pid");

    let mut wrapper = Running(
        wrap(&state, &api, run, "5")
            .args(shell("/bin/sleep 60 & echo $! > \"$1\"; read -r start"))
            .arg("fixture")
            .arg(&pid_file)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    // The command waits on stdin until the background process identity is recorded.
    let member = until(Instant::now() + Duration::from_secs(1), || {
        let pid = fs::read_to_string(&pid_file).ok()?.trim().parse().ok()?;
        group::identity(pid).unwrap()
    });
    wrapper
        .0
        .stdin
        .take()
        .unwrap()
        .write_all(b"start\n")
        .unwrap();
    let status = wrapper.wait();

    let leftover = group::identity(member.pid).unwrap() == Some(member);
    if leftover {
        // SAFETY: signal only the background process whose start marker we recorded.
        unsafe { libc::kill(member.pid, libc::SIGKILL) };
    }
    assert!(status.success());
    assert!(!leftover, "the background member survived settlement");
    assert_settlement(requests.join().unwrap(), issue::DONE);
    assert!(!runfile::path(state.path(), run).unwrap().exists());
}

#[test]
fn wrap_refuses_board_key() {
    let state = State::new();
    let api = Api::new();
    let key = format!("fixture-board-{}", std::process::id());
    let mut wrapper = Running(
        wrap(&state, &api, "board-key", "5")
            .env(BOARD_KEY_ENV, &key)
            .args(shell(&mark_started()))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    let status = until(Instant::now() + Duration::from_secs(1), || {
        let status = wrapper.0.try_wait().unwrap();
        assert!(
            matches!(api.listener.accept(), Err(error) if error.kind() == std::io::ErrorKind::WouldBlock),
            "wrapper contacted Paperclip with {BOARD_KEY_ENV} set"
        );
        status
    });
    assert_eq!(status.code(), Some(2));
    assert!(!state.path().join(STARTED).exists());

    let stdout = std::io::read_to_string(wrapper.0.stdout.take().unwrap()).unwrap();
    let stderr = std::io::read_to_string(wrapper.0.stderr.take().unwrap()).unwrap();

    assert!(stdout.is_empty());
    assert!(stderr.contains(BOARD_KEY_ENV));
    assert!(!stderr.contains(&key));
}

#[cfg(target_os = "macos")]
#[test]
fn wrap_allows_unreadable_group_member() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = Running(
        wrap(&state, &api, "setuid-member", "5")
            .args(shell("/usr/bin/top -l 2 -s 1 >/dev/null"))
            .spawn()
            .unwrap(),
    );

    assert!(wrapper.wait().success());
    assert_settlement(requests.join().unwrap(), issue::DONE);
}

#[test]
fn wrap_settles_when_run_file_cannot_be_written() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);
    fs::write(runfile::dir(state.path()), "not a directory").unwrap();
    let mut wrapper = Running(
        wrap(&state, &api, "no-record", "5")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );

    assert_eq!(wrapper.wait().code(), Some(1));
    assert!(!state.path().join(STARTED).exists());
    until(Instant::now() + Duration::from_secs(1), || {
        requests.is_finished().then_some(())
    });
    assert_settlement(requests.join().unwrap(), issue::BLOCKED);
}

#[test]
fn publish_lock() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(8);
    let leader = format!("leader-${}", adapter_env::RUN_ID);
    let record_leader = format!("echo $$ > {leader}");
    let publish = format!(
        "test -z \"${{{run_key}+x}}${{{BOARD_KEY_ENV}+x}}\" && set -- $(ps -o pgid= -p $$) && test \"$1\" -eq \"$(cat {leader})\" && mkdir publishing && trap 'rmdir publishing' EXIT && echo start >> {ORDER_FILE} && /bin/sleep 0.1 && echo end >> {ORDER_FILE}",
        run_key = adapter_env::API_KEY,
    );

    let mut wrappers: Vec<_> = ["first", "second"]
        .into_iter()
        .map(|run| {
            Running(
                wrap(&state, &api, run, "5")
                    .args([cli::PUBLISH, &publish])
                    .args(shell(&record_leader))
                    .spawn()
                    .unwrap(),
            )
        })
        .collect();

    assert!(wrappers.iter_mut().all(|wrapper| wrapper.wait().success()));
    assert_eq!(
        fs::read_to_string(state.path().join(ORDER_FILE)).unwrap(),
        "start\nend\nstart\nend\n"
    );
    assert_eq!(
        requests
            .join()
            .unwrap()
            .iter()
            .filter(|request| request.body == json!({(issue::STATUS): issue::DONE}))
            .count(),
        2
    );
}
