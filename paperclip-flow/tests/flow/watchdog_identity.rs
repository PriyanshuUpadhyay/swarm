use super::{AGENT, ISSUE, Running, State, WRAPPER_GONE, assert_watchdog_settled, watchdog_once};
use paperclip_flow::{
    group, needs,
    runfile::{RunFile, unix_secs},
};
use std::{os::unix::process::CommandExt, process::Command};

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

fn assert_not_signalled(child: &mut Running) {
    assert!(
        child.0.try_wait().unwrap().is_none(),
        "watchdog signalled an unproven group"
    );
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
    assert_watchdog_settled(&state, &path, &run.run_id, UNPROVEN);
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
    assert_watchdog_settled(&state, &path, &run.run_id, UNPROVEN);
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
    assert_watchdog_settled(&state, &path, &run.run_id, WRAPPER_GONE);
}
