use super::{
    AGENT, ISSUE, Running, State, WRAPPER_GONE, assert_watchdog_settled, until, watchdog,
    watchdog_once, write_stop_claim,
};
use paperclip_flow::{
    cli, group, needs,
    runfile::{self, LockedRun, RunFile, unix_secs},
};
use std::{
    fs,
    io::{BufRead, BufReader, Read},
    os::unix::net::UnixStream,
    os::unix::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

const UNPROVEN: &str = "group identity not proven; processes may remain";

fn sleep_in_group(pgid: i32) -> Running {
    Running(
        Command::new("/bin/sleep")
            .arg("60")
            .process_group(pgid)
            .spawn()
            .unwrap(),
    )
}

fn kill_and_reap(child: &mut Running) {
    child.0.kill().unwrap();
    child.wait();
}

fn run_file(leader: &Running, member: &Running, wrapper_pid: i32) -> RunFile {
    let pgid = leader.0.id() as i32;
    let start = unix_secs();
    let wrapper_start_marker = group::identity(wrapper_pid).unwrap().unwrap().start_marker;
    let group_members =
        [pgid, member.0.id() as i32].map(|pid| group::identity(pid).unwrap().unwrap());

    RunFile {
        run_id: "identity-check".into(),
        issue_id: ISSUE.into(),
        agent_id: AGENT.into(),
        api_url: "http://127.0.0.1:1".into(),
        wrapper_pid,
        pgid,
        leader_start_unix_secs: group::process_start(pgid).unwrap().unwrap(),
        start_unix_secs: start,
        deadline_unix_secs: start + 30,
        wrapper_start_marker: Some(wrapper_start_marker),
        group_members: group_members.into(),
    }
}

fn mark_cmd_started(path: &std::path::Path, start: u64) {
    let mut record: serde_json::Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    record[runfile::field::CMD_STARTED] = serde_json::json!(start);
    fs::write(path, record.to_string()).unwrap();
}

fn assert_not_signalled(child: &mut Running) {
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "watchdog signalled an unproven group"
    );
}

#[test]
fn watchdog_sets_aside_broken_run_and_settles_healthy_run() {
    for mismatched_id in [false, true] {
        let state = State::new();
        let mut healthy_leader = sleep_in_group(0);
        let mut broken_leader = sleep_in_group(0);
        let mut dead_wrapper = sleep_in_group(0);
        let wrapper_pid = dead_wrapper.0.id() as i32;
        let mut broken = run_file(&broken_leader, &broken_leader, wrapper_pid);
        let healthy = run_file(&healthy_leader, &healthy_leader, wrapper_pid);
        kill_and_reap(&mut dead_wrapper);
        let healthy_path = healthy.write(state.path()).unwrap();
        let broken_path = runfile::path(state.path(), "broken").unwrap();

        if mismatched_id {
            broken.run_id = "content-run".into();
            broken.issue_id = "content-issue".into();
            fs::rename(broken.write(state.path()).unwrap(), &broken_path).unwrap();
        } else {
            fs::write(
                &broken_path,
                r#"{"run_id":"content-run","issue_id":"content-issue"}"#,
            )
            .unwrap();
        }

        let mut tick = Running(watchdog(&state).arg(cli::ONCE).spawn().unwrap());
        let status = until(Instant::now() + Duration::from_secs(1), || {
            tick.0.try_wait().unwrap()
        });
        assert_eq!(status.code(), Some(0));
        assert!(healthy_leader.0.try_wait().unwrap().is_some());
        assert_not_signalled(&mut broken_leader);
        assert!(runfile::settled(&healthy_path).is_file());
        assert!(!broken_path.exists());
        assert!(broken_path.with_extension("json.invalid").is_file());

        let entries = needs::list(state.path()).unwrap();
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().any(|entry| {
            entry[needs::RUN_ID] == healthy.run_id
                && entry["kind"] == "wrapper_gone"
                && entry["cause"] == WRAPPER_GONE
        }));
        let entry = entries
            .iter()
            .find(|entry| entry[needs::RUN_ID] == "broken")
            .unwrap();
        assert_eq!(entry["issue_id"], "");
        assert_eq!(entry["kind"], "run_file_unreadable");
        assert_eq!(entry["cause"], "run file unreadable; processes may remain");
    }
}

#[test]
fn concurrent_watchdogs_quarantine_the_same_run() {
    let state = State::new();
    let path = runfile::path(state.path(), "broken").unwrap();
    fs::create_dir(runfile::dir(state.path())).unwrap();
    fs::write(&path, "{").unwrap();
    let deadline = Instant::now() + Duration::from_secs(1);
    let held = LockedRun::acquire(path.clone()).unwrap();
    let mut ticks = [(); 2].map(|()| {
        let (output, input) = UnixStream::pair().unwrap();
        let tick = Running(
            watchdog(&state)
                .arg(cli::ONCE)
                .stderr(Stdio::from(std::os::fd::OwnedFd::from(input)))
                .spawn()
                .unwrap(),
        );
        (tick, output)
    });

    // Both passes must see the same active file and try to take its lock.
    const WAITING: &[u8] = b"flow-watchdog: waiting for run lock\n";
    for (_, output) in &mut ticks {
        output
            .set_read_timeout(Some(deadline.saturating_duration_since(Instant::now())))
            .unwrap();
        let mut message = [0; WAITING.len()];
        output.read_exact(&mut message).unwrap();
        assert_eq!(&message, WAITING);
    }
    drop(held);

    let statuses = ticks
        .each_mut()
        .map(|(tick, _)| until(deadline, || tick.0.try_wait().unwrap()));
    assert_eq!(statuses.map(|status| status.code()), [Some(0); 2]);
    assert!(!path.exists());
    assert!(path.with_extension("json.invalid").is_file());
    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0][needs::RUN_ID], "broken");
}

#[test]
fn watchdog_recovers_when_owner_stop_claim_is_unreadable() {
    let state = State::new();
    let mut leader = sleep_in_group(0);
    let mut dead_wrapper = sleep_in_group(0);
    let run = run_file(&leader, &leader, dead_wrapper.0.id() as i32);
    kill_and_reap(&mut dead_wrapper);

    let path = run.write(state.path()).unwrap();
    mark_cmd_started(&path, run.start_unix_secs);
    write_stop_claim(&state, &run.run_id, "{}");

    watchdog_once(&state);
    assert!(leader.0.try_wait().unwrap().is_some());
    assert_watchdog_settled(&state, &path, &run.run_id, "wrapper_gone", WRAPPER_GONE);
}

#[test]
fn watchdog_attempts_both_needs_writes_on_owner_stop() {
    let state = State::new();
    let mut leader = sleep_in_group(0);
    let mut dead_wrapper = sleep_in_group(0);
    let mut run = run_file(&leader, &leader, dead_wrapper.0.id() as i32);
    run.leader_start_unix_secs ^= 1; // No permission to signal this group.
    kill_and_reap(&mut dead_wrapper);

    let path = run.write(state.path()).unwrap();
    mark_cmd_started(&path, run.start_unix_secs);
    write_stop_claim(&state, &run.run_id, r#"{"at_unix_secs":1}"#);
    fs::write(state.path().join(needs::ENTRY_FILE), "{}").unwrap();

    let mut tick = Running(
        watchdog(&state)
            .arg(cli::ONCE)
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    assert_eq!(tick.wait().code(), Some(1));
    let failures = BufReader::new(tick.0.stderr.take().unwrap())
        .lines()
        .map(Result::unwrap)
        .filter(|line| line.contains("could not write needs-you entry"))
        .count();
    assert_eq!(failures, 2);
    assert_not_signalled(&mut leader);
}

#[test]
fn watchdog_retries_needs_writes_before_moving_run_files() {
    let state = State::new();
    let mut leader = sleep_in_group(0);
    let mut dead_wrapper = sleep_in_group(0);
    let run = run_file(&leader, &leader, dead_wrapper.0.id() as i32);
    kill_and_reap(&mut dead_wrapper);

    let path = run.write(state.path()).unwrap();
    let broken = runfile::path(state.path(), "broken").unwrap();
    fs::write(&broken, "{").unwrap();
    let heartbeat = state.path().join("watchdog.json");
    let old = r#"{"last_check_unix_secs":1,"tick_secs":15}"#;
    fs::write(&heartbeat, old).unwrap();
    let needs_path = state.path().join(needs::ENTRY_FILE);
    fs::write(&needs_path, "{}").unwrap();

    let mut tick = Running(watchdog(&state).arg(cli::ONCE).spawn().unwrap());
    assert_eq!(tick.wait().code(), Some(1));
    assert_eq!(fs::read_to_string(&heartbeat).unwrap(), old);
    assert!(leader.0.try_wait().unwrap().is_some());
    assert!(path.is_file());
    assert!(!runfile::settled(&path).exists());
    assert!(broken.is_file());
    assert!(!runfile::invalid_path(&broken).exists());

    fs::remove_file(needs_path).unwrap();
    watchdog_once(&state);

    assert!(!path.exists());
    let settled = super::settled_run(&state, &run.run_id);
    assert!(
        settled
            .get(runfile::field::WATCHDOG_CLEANUP_CAUSE)
            .is_none()
    );
    assert!(!broken.exists());
    assert!(runfile::invalid_path(&broken).is_file());

    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries.len(), 2);
    assert!(entries.iter().any(|entry| {
        entry[needs::RUN_ID] == run.run_id
            && entry["kind"] == "wrapper_gone"
            && entry["cause"] == WRAPPER_GONE
    }));
    assert!(entries.iter().any(|entry| {
        entry[needs::RUN_ID] == "broken" && entry["kind"] == needs::RUN_FILE_UNREADABLE
    }));
    assert_ne!(fs::read_to_string(heartbeat).unwrap(), old);
}

#[test]
fn watchdog_retries_with_the_saved_cleanup_cause() {
    for (claimed_before_cleanup, kind, cause, outcome) in [
        (true, "stopped", "stopped by you", "stopped"),
        (false, "wrapper_gone", WRAPPER_GONE, "blocked"),
    ] {
        let state = State::new();
        let mut leader = sleep_in_group(0);
        let mut dead_wrapper = sleep_in_group(0);
        let run = run_file(&leader, &leader, dead_wrapper.0.id() as i32);
        kill_and_reap(&mut dead_wrapper);

        let path = run.write(state.path()).unwrap();
        mark_cmd_started(&path, run.start_unix_secs);
        if claimed_before_cleanup {
            write_stop_claim(&state, &run.run_id, r#"{"at_unix_secs":1}"#);
        }
        let needs_path = state.path().join(needs::ENTRY_FILE);
        fs::write(&needs_path, "{}").unwrap();

        let mut tick = Running(watchdog(&state).arg(cli::ONCE).spawn().unwrap());
        let status = until(Instant::now() + Duration::from_secs(1), || {
            tick.0.try_wait().unwrap()
        });
        assert_eq!(status.code(), Some(1));
        assert!(leader.0.try_wait().unwrap().is_some());
        assert!(path.is_file());
        assert!(!runfile::settled(&path).exists());

        if !claimed_before_cleanup {
            let claim = serde_json::json!({ "at_unix_secs": unix_secs() });
            write_stop_claim(&state, &run.run_id, &claim.to_string());
        }
        fs::remove_file(needs_path).unwrap();
        watchdog_once(&state);

        assert_watchdog_settled(&state, &path, &run.run_id, kind, cause);
        assert_eq!(
            super::settled_run(&state, &run.run_id)["settled"]["outcome"],
            outcome
        );
    }
}

#[test]
fn watchdog_keeps_the_wrappers_result_when_finishing_cleanup() {
    let state = State::new();
    let mut leader = sleep_in_group(0);
    let run = run_file(&leader, &leader, std::process::id() as i32);
    let path = run.write(state.path()).unwrap();
    let mut active: serde_json::Value =
        serde_json::from_reader(fs::File::open(&path).unwrap()).unwrap();
    active["settled"] = serde_json::json!({
        "outcome": "blocked", "cause": "command failed", "command_result": "exit 101",
        "publish_result": null, "exit_code": 101, "paperclip_status": "blocked", "at_unix_secs": 1,
    });
    active["future_field"] = serde_json::json!({"must_keep": true});
    fs::write(&path, active.to_string()).unwrap();

    watchdog_once(&state);
    assert!(leader.0.try_wait().unwrap().is_some());
    assert_eq!(super::settled_run(&state, &run.run_id), active);
    assert!(needs::list(state.path()).unwrap().is_empty());
}

#[test]
fn watchdog_rejects_stale_member_marker() {
    let state = State::new();
    let mut leader = sleep_in_group(0);
    let mut member = sleep_in_group(leader.0.id() as i32);
    let mut dead_wrapper = sleep_in_group(0);
    let mut run = run_file(&leader, &member, dead_wrapper.0.id() as i32);
    kill_and_reap(&mut dead_wrapper);
    kill_and_reap(&mut leader);
    for member in &mut run.group_members {
        member.start_marker ^= 1;
    }

    let path = run.write(state.path()).unwrap();
    watchdog_once(&state);
    assert_not_signalled(&mut member);
    assert_watchdog_settled(&state, &path, &run.run_id, "processes_may_remain", UNPROVEN);
}

#[test]
fn watchdog_rejects_stale_leader_identity() {
    let mut leader = sleep_in_group(0);
    let mut member = sleep_in_group(leader.0.id() as i32);
    let mut dead_wrapper = sleep_in_group(0);
    let mut run = run_file(&leader, &member, dead_wrapper.0.id() as i32);
    kill_and_reap(&mut dead_wrapper);

    // Each guard has a valid member to prove the group if that guard is absent.
    run.group_members[0].start_marker ^= 1;
    assert_refuses_to_stop(&run, &mut leader, &mut member);

    run.group_members[0].start_marker ^= 1;
    run.leader_start_unix_secs ^= 1;
    assert_refuses_to_stop(&run, &mut leader, &mut member);
}

fn assert_refuses_to_stop(run: &RunFile, leader: &mut Running, member: &mut Running) {
    let state = State::new();
    let path = run.write(state.path()).unwrap();
    watchdog_once(&state);
    assert_not_signalled(leader);
    assert_not_signalled(member);
    assert_watchdog_settled(&state, &path, &run.run_id, "processes_may_remain", UNPROVEN);
}

#[test]
fn watchdog_leaves_only_the_recorded_live_wrapper_alone() {
    let state = State::new();
    let mut leader = sleep_in_group(0);
    let mut member = sleep_in_group(leader.0.id() as i32);
    let mut run = run_file(&leader, &member, std::process::id() as i32);

    let path = run.write(state.path()).unwrap();
    watchdog_once(&state);
    assert!(path.is_file());
    assert!(needs::list(state.path()).unwrap().is_empty());
    assert_not_signalled(&mut leader);
    assert_not_signalled(&mut member);

    run.wrapper_start_marker = Some(run.wrapper_start_marker.unwrap() ^ 1);
    run.write(state.path()).unwrap();
    watchdog_once(&state);
    assert_watchdog_settled(&state, &path, &run.run_id, "wrapper_gone", WRAPPER_GONE);
}
