use super::{AgentMode, RECOVERY_WAIT_SECS, checkout, log_group_gone, no_repeat, start};
use crate::{
    RUNNING_STATUS, Result, board, check,
    fixture::{Fixture, Server, group_gone},
    get, log, text, wait,
};
use paperclip_flow::{paperclip::issue, runfile::RunFile};
use std::{
    fs, io, thread,
    time::{Duration, Instant},
};

pub(super) fn observe_killed(
    f: &Fixture,
    active: &RunFile,
    observer: &board::Observer,
) -> Result<()> {
    let issue = &active.issue_id;
    let no_start = |record| -> Result<()> {
        let (starts, runs) = f.start_counts(issue, record)?;
        check(
            (starts, runs) == (1, 1),
            &format!("work replayed: {starts} command starts and {runs} runs"),
        )
    };
    wait(60, "Board lease expiry and blocked Paperclip issue", || {
        no_start(false)?;
        let row = observer.task()?;
        check(
            row["epoch"] == 1,
            "another Board worker already claimed the task",
        )?;
        let blocked = f.state(issue, false)?[issue::STATUS] == issue::BLOCKED;
        Ok((row["state"] == "ready" && blocked).then_some(()))
    })?;
    log("QUEUE_LEASE_EXPIRED state=ready epoch=1; Paperclip issue is blocked")?;

    let observation = 3 * f.settings.tick_secs;
    let deadline = Instant::now() + Duration::from_secs(observation);
    let held = observer.claim(observation + 30)?.require_success()?;
    let epoch = &held["claim"]["epoch"];
    log(format!("QUEUE_OBSERVER_CLAIM issue={issue} epoch={epoch}"))?;
    check(epoch == 2, "expected the observer to take the second claim")?;
    let agent = text(&f.state(issue, false)?, "assigneeAgentId")?;
    let response = checkout(&f.board, issue, &agent)?;
    check(
        response.status == 409 && f.state(issue, true)?[issue::STATUS] == issue::BLOCKED,
        "the Paperclip checkout guard did not refuse the observer on the blocked issue",
    )?;
    log("QUEUE_OBSERVER_DENIED by Paperclip checkout; no fixture command started")?;

    let mut reads = 0;
    while Instant::now() < deadline {
        no_start(false)?;
        let snapshot = observer.task()?;
        check(
            snapshot["epoch"] == 2,
            &format!(
                "unexpected Board claim epoch during observation: {}",
                snapshot["epoch"]
            ),
        )?;
        check(
            f.state(issue, false)?[issue::STATUS] == issue::BLOCKED,
            "Paperclip issue no longer blocked during observation",
        )?;
        reads += 1;
        thread::sleep(Duration::from_secs(1));
    }
    log(format!(
        "QUEUE_OBSERVER_WINDOW {observation}s reads={reads} epoch=2; no new command"
    ))?;
    no_start(true)
}

pub(super) fn finish_hang(
    f: &Fixture,
    queue: &board::Queue,
    active: &RunFile,
    deadline: Instant,
    mut entry: bool,
) -> Result<()> {
    let issue = &active.issue_id;
    log("strict Board hang check: Needs you entry is required even after wrapper settlement")?;
    while !entry && Instant::now() < deadline {
        thread::sleep(Duration::from_secs(1));
        entry = f.needs(issue, &active.run_id)?;
    }
    let row = queue.task(issue)?;
    log(format!(
        "QUEUE_AFTER_HANG state={} epoch={}",
        row["state"], row["epoch"]
    ))?;
    check(
        row["epoch"] == 1 && f.start_counts(issue, true)? == (1, 1),
        "Board hang repeated the claim or command",
    )?;
    check(
        f.state(issue, true)?[issue::STATUS] == issue::BLOCKED,
        "Paperclip hang did not stay blocked",
    )?;
    log(format!(
        "Needs you entry: {entry} (strict; up to {RECOVERY_WAIT_SECS}s)"
    ))?;
    check(entry, "hang did not show in Needs you within 300s")
}

pub(super) fn after_paperclip_restart(
    f: &Fixture,
    queue: &board::Queue,
    active: &RunFile,
) -> Result<()> {
    let issue = &active.issue_id;
    await_restart_group(active.pgid)?;
    no_repeat(f, issue)?;
    let task = queue.task(issue)?;
    log(format!(
        "QUEUE_AFTER_PAPERCLIP_RESTART board_pid={} state={} epoch={}",
        queue.pid(),
        task["state"],
        task["epoch"]
    ))?;
    check(
        task["state"]
            .as_str()
            .is_some_and(|state| state != "claimed")
            && task["epoch"] == 1,
        "Paperclip restart stranded or replayed its Board claim",
    )
}

fn await_restart_group(pgid: i32) -> Result<()> {
    wait(60, "process group to clear after restart", || {
        Ok(group_gone(pgid)?.then_some(()))
    })?;
    log_group_gone(pgid)
}

pub(super) fn restart_board(server: &Server, f: &mut Fixture) -> Result<()> {
    let issue = start(f, "restart-board", AgentMode::HeldExit0, 45)?;
    let active = f.active(&issue)?;
    let queue = f
        .queue
        .as_ref()
        .ok_or_else(|| io::Error::other("missing OpenBoard queue"))?;
    board::held_claim(f, queue, &active)?;
    let worker = queue.scoped_worker(&issue)?;
    let before = worker.task()?;
    f.queue
        .as_mut()
        .ok_or_else(|| io::Error::other("missing OpenBoard queue"))?
        .restart()?;
    server.listeners(false)?;

    let after = worker.task()?;
    let actor = text(&after["claim"], "actor")?;
    check(
        after["state"] == "claimed" && after["epoch"] == 1 && before["claim"]["actor"] == actor,
        "OpenBoard restart changed the held claim or worker access",
    )?;
    let run = get(
        &f.board,
        &format!("/api/heartbeat-runs/{}", active.run_id),
        true,
    )?;
    check(
        run["status"] == RUNNING_STATUS,
        "Paperclip worker did not stay running during OpenBoard restart",
    )?;
    log(format!(
        "OPENBOARD_HELD_AFTER_RESTART issue={issue} run={} epoch=1 actor={actor}",
        active.run_id
    ))?;
    fs::File::create(board::finish_path(&f.scratch, &active.run_id))?;
    wait(
        20,
        "same scoped worker to complete after OpenBoard restart",
        || Ok((worker.task()?["state"] == "completed").then_some(())),
    )?;
    await_restart_group(active.pgid)?;
    no_repeat(f, &issue)?;
    let final_task = worker.task()?;
    log(format!(
        "QUEUE_AFTER_OPENBOARD_RESTART state={} epoch={}",
        final_task["state"], final_task["epoch"]
    ))?;
    check(
        final_task["state"] == "completed" && final_task["epoch"] == 1,
        "OpenBoard restart stranded or replayed its Board claim",
    )
}
