//! flow-watchdog: its scan, Needs-you handling and the links between runs of one issue, a dead
//! wrapper, and freeing an issue.

use super::*;

#[test]
fn watchdog_once_records_completed_empty_scan() {
    let state = State::new();
    let before = runfile::unix_secs();
    watchdog_once(&state);

    let path = state.path().join("watchdog.json");
    let heartbeat: Value = serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
    let checked = heartbeat["last_check_unix_secs"].as_u64().unwrap();
    assert!((before..=runfile::unix_secs()).contains(&checked));
    assert_eq!(heartbeat["tick_secs"], 15);

    let earlier = json!({"last_check_unix_secs": 1, "tick_secs": 15});
    fs::write(&path, earlier.to_string()).unwrap();
    fs::write(runfile::dir(state.path()), "not a directory").unwrap();
    let mut tick = Running(watchdog(&state).arg(cli::ONCE).spawn().unwrap());
    assert!(!tick.wait().success());
    assert_eq!(
        serde_json::from_reader::<_, Value>(fs::File::open(&path).unwrap()).unwrap(),
        earlier
    );
}

#[test]
fn mark_needs_handled_then_undo() {
    let state = State::new();
    let state = state.path();
    fs::write(
        state.join("needs-you.json"),
        r#"[{"id":"old:failed","kind":"failed","issue_id":"issue","run_id":"old","issue_key":null,"cause":"command failed","command_result":null,"exit_code":null,"at_unix_secs":1,"handled_unix_secs":null,"newer_run_id":null,"future":{"detail":"keep"}}]"#,
    )
    .unwrap();

    needs::set_handled(state, "old:failed", true, 2).unwrap();
    needs::set_handled(state, "old:failed", true, 3).unwrap();
    let entries = needs::list(state).unwrap();
    assert_eq!(entries[0]["handled_unix_secs"], 2);
    assert_eq!(entries[0]["future"], json!({"detail": "keep"}));

    needs::set_handled(state, "old:failed", false, 4).unwrap();
    assert_eq!(
        needs::list(state).unwrap()[0]["handled_unix_secs"],
        Value::Null
    );
}

#[test]
fn undo_leaves_superseded_entry_unchanged() {
    let state = State::new();
    let state = state.path();
    let mut entry = needs::Entry::new("issue", "old", "failed", "command failed", 1);
    entry.newer_run_id = Some("new".into());
    needs::upsert(state, entry).unwrap();
    let path = state.join("needs-you.json");
    let before = fs::read(&path).unwrap();
    assert!(matches!(
        needs::set_handled(state, "old:failed", false, 2),
        Err(needs::HandledError::Superseded)
    ));
    assert_eq!(fs::read(path).unwrap(), before);
}

#[test]
fn link_newer_run_to_previous_entries_on_same_issue() {
    let state = State::new();
    let state = state.path();
    let runs = [
        ("issue", "old"),
        ("issue", "new"),
        ("other", "other"),
        ("", "unknown"),
    ];

    for (issue, run) in runs {
        assert!(
            needs::upsert(
                state,
                needs::Entry::new(issue, run, "failed", "command failed", 1)
            )
            .unwrap()
        );
    }

    // A repeat of a known entry adds none.
    assert!(
        !needs::upsert(
            state,
            needs::Entry::new("issue", "old", "failed", "repeat", 2)
        )
        .unwrap()
    );

    assert_eq!(needs::link_newer(state, "issue", "new").unwrap(), 1);
    assert_eq!(needs::link_newer(state, "issue", "new").unwrap(), 0);

    let entries = needs::list(state).unwrap();
    assert_eq!(entries[0]["newer_run_id"], "new");
    assert_eq!(entries[0]["cause"], "command failed");
    assert!(
        entries[1..]
            .iter()
            .all(|entry| entry["newer_run_id"].is_null())
    );
}

#[test]
fn watchdog_dead_wrapper() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(2);
    let run = "abandoned";
    // The tree, and a process that left its session, which only the sweep of the box finds.
    let script = format!("{}; {}", leave_a_process("."), live_tree());
    let mut wrapper = Running(
        wrap(&state, &api, run, "15")
            .args(shell(&script))
            .spawn()
            .unwrap(),
    );

    let pids = pids(&state, run);
    let left = left_process(&state, run);
    let path = runfile::path(state.path(), run).unwrap();
    until(Instant::now() + Duration::from_secs(1), || {
        path.is_file().then_some(())
    });

    let active = fs::read(&path).unwrap();
    fs::write(state.path().join("stopped.json"), r#"{"at_unix_secs":1}"#).unwrap();
    wrapper.0.kill().unwrap();
    wrapper.wait();
    requests.join().unwrap();
    assert!(runfile::home(state.path(), run).unwrap().exists());
    watchdog_once(&state);
    // Owner decision: a settled run leaves no run folder, also when its wrapper died.
    assert_run_folder_gone(&state, run);
    assert_stopped(&pids);
    assert_box_empty(left);
    assert_watchdog_settled(&state, &path, run, "wrapper_gone", WRAPPER_GONE);
    let outcome = settled_run(&state, run);
    assert_eq!(outcome["settled"]["outcome"], "blocked");
    assert!(outcome["settled"]["paperclip_status"].is_null());

    // A crash after writing the result and before removing the active file leaves both.
    fs::write(&path, active).unwrap();
    watchdog_once(&state);
    assert_eq!(settled_run(&state, run), outcome);
    assert_eq!(needs::list(state.path()).unwrap().len(), 1);
}

#[test]
fn watchdog_free() {
    let state = State::new();
    let api = Api::new();
    let requests = api.serve(1);

    let mut watchdog = Running(
        watchdog(&state)
            .args([
                cli::FREE,
                ISSUE,
                cli::API_URL,
                &api.url,
                cli::AGENT_ID,
                AGENT,
            ])
            .spawn()
            .unwrap(),
    );

    assert!(watchdog.wait().success());
    let requests = requests.join().unwrap();
    assert_issue_patch(&requests[0]);
    assert_eq!(requests[0].body, json!({(issue::STATUS): issue::TODO}));
    assert_eq!(
        api.listener.accept().err().unwrap().kind(),
        std::io::ErrorKind::WouldBlock
    );
}
