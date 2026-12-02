use super::*;
use std::os::unix::fs::PermissionsExt;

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
    let file = settled_run(&state, "timed");
    let outcome = &file["settled"];
    assert_eq!(outcome["outcome"], "blocked");
    assert!(outcome["cause"].as_str().unwrap().contains("time limit"));
    assert_eq!(outcome["command_result"], "exit 0");
    assert_eq!(outcome["exit_code"], 0);
    assert_eq!(outcome["paperclip_status"], "blocked");
    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries[0]["kind"], "failed");
    assert_eq!(entries[0]["command_result"], outcome["command_result"]);
    assert_eq!(entries[0]["exit_code"], outcome["exit_code"]);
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
        (RUN_READ_FAILS, Some(PROJECT), false, None, "api_failed"),
        (
            ISSUE_READ_FAILS,
            Some(PROJECT),
            false,
            Some(UNREADABLE_ISSUE),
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
        let read_count = if issue_get.is_some() { 2 } else { 1 };
        let requests = api.serve(read_count + if stopped { 2 } else { 0 });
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
        if stopped {
            assert_settlement(requests, issue::BLOCKED);
        }

        let run = settled_run(&state, run_id);
        assert_eq!(
            run["settled"]["paperclip_status"],
            if stopped {
                json!("blocked")
            } else {
                Value::Null
            }
        );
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
                "test -n \"${}\" && pwd > workspace && echo started >> {STARTS_FILE}",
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

    let file = settled_run(&state, "success");
    let cwd = fs::read_to_string(state.path().join("workspace")).unwrap();
    assert_eq!(file["workspace"], cwd.trim_end());
    assert_eq!(file["project_id"], PROJECT);
    assert_eq!(file["issue_key"], "PC-1");
    assert!(file["cmd_started_unix_secs"].is_u64());
    assert_eq!(file["settled"]["outcome"], "done");
    assert_eq!(file["settled"]["command_result"], "exit 0");
    assert_eq!(file["settled"]["paperclip_status"], "done");

    let sample: Value = serde_json::from_str(include_str!(
        "../fixtures/state/runs/run-failed.json.settled"
    ))
    .unwrap();
    assert_eq!(
        file.as_object().unwrap().keys().collect::<Vec<_>>(),
        sample.as_object().unwrap().keys().collect::<Vec<_>>()
    );
}

#[test]
fn wrap_links_existing_and_late_entries_for_older_runs() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);
    let mut old = needs::Entry::new(ISSUE, "older", "failed", "command failed", 1);
    old.handled_unix_secs = Some(2);
    needs::upsert(state.path(), old).unwrap();

    needs::upsert(
        state.path(),
        needs::Entry::new(
            ISSUE,
            "older",
            needs::PROCESSES_MAY_REMAIN,
            "cleanup unconfirmed",
            1,
        ),
    )
    .unwrap();
    needs::upsert(
        state.path(),
        needs::Entry::new("other-issue", "other", "failed", "command failed", 1),
    )
    .unwrap();

    let path = runfile::path(state.path(), "older").unwrap();
    fs::create_dir(runfile::dir(state.path())).unwrap();
    let mut history: Value = serde_json::from_str(include_str!(
        "../fixtures/state/runs/run-older.json.settled"
    ))
    .unwrap();
    history["run_id"] = json!("older");
    history["issue_id"] = json!(ISSUE);
    history["cmd_started_unix_secs"] = json!(1);
    fs::write(runfile::settled(&path), history.to_string()).unwrap();

    let held = paperclip_flow::lock::exclusive(
        &state.path().join("needs-you.lock"),
        Instant::now() + Duration::from_secs(1),
    )
    .unwrap();

    let mut wrapper = Running(
        wrap(&state, &api, "later", "5")
            .args(shell("exit 0"))
            .spawn()
            .unwrap(),
    );

    let path = runfile::settled(&runfile::path(state.path(), "later").unwrap());
    until(Instant::now() + Duration::from_secs(1), || {
        path.is_file().then_some(())
    });
    drop(held);
    assert!(wrapper.wait().success());
    assert_settlement(requests.join().unwrap(), issue::DONE);

    let late = needs::Entry::new(
        ISSUE,
        "older",
        "source_closed",
        "closed",
        runfile::unix_secs(),
    );
    needs::upsert(state.path(), late).unwrap();

    needs::upsert(
        state.path(),
        needs::Entry::new(
            ISSUE,
            "older",
            needs::RUN_FILE_UNREADABLE,
            "cleanup unconfirmed",
            1,
        ),
    )
    .unwrap();

    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries[0]["newer_run_id"], "later");
    assert_eq!(entries[0]["handled_unix_secs"], 2);
    assert!(entries[1]["newer_run_id"].is_null());
    assert!(entries[2]["newer_run_id"].is_null());
    assert_eq!(entries[3]["newer_run_id"], "later");
    assert!(entries[4]["newer_run_id"].is_null());
}

#[test]
fn wrap_keeps_command_success_when_paperclip_write_fails() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve_with_patch_rejected(4, true);
    let mut wrapper = Running(
        wrap(&state, &api, "patch-rejected", "5")
            .args(shell("exit 0"))
            .spawn()
            .unwrap(),
    );
    assert_eq!(wrapper.wait().code(), Some(1));
    assert_settlement(requests.join().unwrap(), issue::DONE);

    let run = settled_run(&state, "patch-rejected");
    assert_eq!(run["settled"]["outcome"], "done");
    assert_eq!(run["settled"]["command_result"], "exit 0");
    assert!(run["settled"]["paperclip_status"].is_null());
    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["kind"], "api_failed");
    assert_eq!(entries[0]["exit_code"], 0);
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
    fs::create_dir(runfile::dir(state.path())).unwrap();
    let path = runfile::path(state.path(), "no-record").unwrap();
    fs::create_dir(path.with_extension("lock")).unwrap();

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
    assert_eq!(needs::list(state.path()).unwrap()[0]["kind"], "failed");
}

#[test]
fn owner_stop_during_publish_keeps_the_command_result() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);
    let run_id = "owner-stopped";
    let path = runfile::path(state.path(), run_id).unwrap();
    let marker = state.path().join("publishing-pid");

    let mut wrap = Running(
        wrap(&state, &api, run_id, "5")
            .args([
                cli::PUBLISH,
                "trap 'echo stopped > publisher-term; exit 0' TERM; echo $$ > publishing-pid; read -r stop",
            ])
            .args(shell("exit 0"))
            .stdin(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    let deadline = Instant::now() + Duration::from_secs(1);
    let (run, member) = until(deadline, || {
        let pid = fs::read_to_string(&marker).ok()?.trim().parse().ok()?;
        Some((
            runfile::RunFile::read(&path).ok()?,
            group::identity(pid).ok()??,
        ))
    });

    let held = runfile::LockedRun::acquire(path.clone()).unwrap();
    let claims = state.path().join(runfile::STOP_CLAIMS_DIR);
    fs::create_dir(&claims).unwrap();
    fs::write(
        claims.join(format!("{run_id}.json")),
        r#"{"at_unix_secs":1}"#,
    )
    .unwrap();

    let mut members = run.group_members;
    if !members.contains(&member) {
        members.push(member);
    }
    assert!(group::stop_verified(run.pgid, &members).unwrap());
    drop(held);

    assert_eq!(wrap.wait().code(), Some(1));
    assert_eq!(
        fs::read_to_string(state.path().join("publisher-term")).unwrap(),
        "stopped\n"
    );
    assert_settlement(requests.join().unwrap(), issue::BLOCKED);
    let file = settled_run(&state, run_id);
    assert!(file["publish_started_unix_secs"].is_u64());
    assert_eq!(file["settled"]["outcome"], "stopped");
    assert_eq!(file["settled"]["command_result"], "exit 0");
    assert_eq!(file["settled"]["publish_result"], "stopped during publish");
    assert_eq!(needs::list(state.path()).unwrap()[0]["kind"], "stopped");
}

#[test]
fn publish_lock() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(8);
    let deadline = Instant::now() + Duration::from_secs(1);
    let held =
        paperclip_flow::lock::exclusive(&state.path().join("publish.lock"), deadline).unwrap();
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

    for id in ["first", "second"] {
        until(deadline, || {
            state
                .path()
                .join(format!("leader-{id}"))
                .is_file()
                .then_some(())
        });
        let active: Value = serde_json::from_reader(
            fs::File::open(runfile::path(state.path(), id).unwrap()).unwrap(),
        )
        .unwrap();
        assert!(active.get("publish_started_unix_secs").unwrap().is_null());
    }

    drop(held);
    assert!(wrappers.iter_mut().all(|wrapper| wrapper.wait().success()));

    for id in ["first", "second"] {
        let run = settled_run(&state, id);
        let saved = run["publish_started_unix_secs"].as_u64().unwrap();
        assert!(saved >= run["cmd_started_unix_secs"].as_u64().unwrap());
        assert_eq!(run["settled"]["publish_result"], "exit 0");
    }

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

#[test]
fn wrap_reports_settlement_when_local_store_fails() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = Running(
        wrap(&state, &api, "unwritable", "5")
            .args(shell("chmod 500 runs && exit 0"))
            .spawn()
            .unwrap(),
    );

    let status = wrapper.wait();
    fs::set_permissions(
        runfile::dir(state.path()),
        fs::Permissions::from_mode(0o700),
    )
    .unwrap();
    assert_eq!(status.code(), Some(1));
    until(Instant::now() + Duration::from_secs(1), || {
        requests.is_finished().then_some(())
    });
    assert_settlement(requests.join().unwrap(), issue::BLOCKED);
    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries[0]["kind"], "failed");
    assert_eq!(entries[0]["command_result"], "exit 0");
}

#[test]
fn unreadable_stop_claim_reports_once_without_blocking_publish() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);
    let id = "claim-error";
    let claims = state.path().join(runfile::STOP_CLAIMS_DIR);
    fs::create_dir(&claims).unwrap();
    fs::write(claims.join(format!("{id}.json")), "{}").unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    let held =
        paperclip_flow::lock::exclusive(&state.path().join("publish.lock"), deadline).unwrap();

    let (output, input) = std::os::unix::net::UnixStream::pair().unwrap();
    output
        .set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))
        .unwrap();
    let mut wrapper = Running(
        wrap(&state, &api, id, "1")
            .args([cli::PUBLISH, "exit 0"])
            .args(shell("exit 0"))
            .stderr(Stdio::from(std::os::fd::OwnedFd::from(input)))
            .spawn()
            .unwrap(),
    );
    let mut output = BufReader::new(output);
    let mut errors = String::new();
    output.read_line(&mut errors).unwrap();
    drop(held);

    assert!(wrapper.wait().success());
    output.read_to_string(&mut errors).unwrap();
    assert_eq!(errors.matches("could not read owner stop claim").count(), 1);
    assert_settlement(requests.join().unwrap(), issue::DONE);
}

#[test]
fn wrap_classifies_bad_connection_setting_as_api_failed() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(2);
    let mut wrapper = Running(
        wrap(&state, &api, "bad-agent-id", "5")
            .env_remove(adapter_env::AGENT_ID)
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );

    assert_eq!(wrapper.wait().code(), Some(1));
    assert!(!state.path().join(STARTED).exists());
    assert_eq!(requests.join().unwrap().len(), 2);
    assert_eq!(needs::list(state.path()).unwrap()[0]["kind"], "api_failed");
    let row = include_str!("../../STATE.md")
        .lines()
        .find(|line| line.starts_with("| `api_failed` |"))
        .unwrap();
    assert!(row.contains("invalid Paperclip connection setting"));
}
