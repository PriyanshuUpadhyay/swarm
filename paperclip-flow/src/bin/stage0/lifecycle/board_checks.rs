use super::{
    AgentMode, FREE_WAIT_SECS, FreeCall, RECOVERY_WAIT_SECS, checkout, find_new_run,
    log_group_gone, log_wake, no_repeat, recover_kill, start,
};
use crate::{
    RUNNING_STATUS, Result, board, check,
    fixture::{Fixture, Server, group_gone},
    get, inconclusive, log, request, text, wait,
};
use paperclip_flow::{paperclip::issue, runfile::RunFile};
use std::{
    fs, io, thread,
    time::{Duration, Instant},
};

pub(super) fn candidate(f: &Fixture, queue: &board::Queue, name: &str) -> Result<()> {
    let issue = start(f, name, AgentMode::HeldExit0, 45)?;
    let active = f.active(&issue)?;
    board::held_claim(f, queue, &active)?;

    fs::File::create(board::finish_path(&f.scratch, &active.run_id))?;
    wait(20, "vb to settle the claim", || {
        Ok((queue.task(&issue)?["state"] == "completed").then_some(()))
    })?;
    check(
        f.starts(&active.run_id)? == 1,
        "Board command started more than once",
    )
}

pub(super) fn exit0(f: &Fixture, queue: &board::Queue, issue: &str) -> Result<()> {
    let task_id = board::task_id(&f.scratch, issue)?;
    let task = queue.task(issue)?;
    let runs = f.runs(issue, true)?;
    let run = runs
        .first()
        .ok_or_else(|| io::Error::other("missing Paperclip success run"))?;
    let run_id = text(run, "id")?;
    let starts = f.starts(&run_id)?;

    log(format!(
        "QUEUE_EXIT0 issue={issue} run={run_id} task={task_id} state={} claim_epoch={} command_starts={starts}",
        task["state"], task["epoch"]
    ))?;
    check(
        task["state"] == "completed"
            && task["epoch"] == 1
            && task["claim"].is_null()
            && runs.len() == 1
            && run["status"] == "succeeded"
            && starts == 1,
        "exit 0 did not leave one completed Board task and one succeeded command",
    )
}

pub(super) fn observe_killed(
    f: &Fixture,
    active: &RunFile,
    observer: &board::Observer,
) -> Result<u64> {
    let issue = &active.issue_id;
    let no_start = |record| -> Result<()> {
        let (starts, runs) = f.start_counts(issue, record)?;
        check(
            (starts, runs) == (1, 1),
            &format!("work replayed: {starts} command starts and {runs} runs"),
        )
    };

    let state = wait(
        60,
        "Board claim to end and Paperclip issue to block",
        || {
            no_start(false)?;
            let row = observer.task()?;
            check(
                row["epoch"] == 1,
                "another Board worker already claimed the task",
            )?;
            let blocked = f.state(issue, false)?[issue::STATUS] == issue::BLOCKED;
            let state = text(&row, "state")?;
            Ok((matches!(state.as_str(), "ready" | "failed") && blocked).then_some(state))
        },
    )?;
    log(format!(
        "QUEUE_CLAIM_ENDED state={state} epoch=1; Paperclip issue is blocked"
    ))?;

    let observation = 3 * f.settings.tick_secs;
    let deadline = Instant::now() + Duration::from_secs(observation);
    let response = observer.claim(observation + board::LEASE_SECS)?;

    let epoch = if state == "ready" {
        check(
            (200..300).contains(&response.status),
            &format!("OpenBoard observer claim returned HTTP {}", response.status),
        )?;
        let claimed = response.body;
        log(format!(
            "QUEUE_OBSERVER_CLAIM issue={issue} epoch={}",
            claimed["claim"]["epoch"]
        ))?;
        check(
            claimed["claim"]["epoch"] == 2,
            "expected the observer to take the second claim",
        )?;

        let agent = text(&f.state(issue, false)?, "assigneeAgentId")?;
        let response = checkout(&f.board, issue, &agent)?;
        check(
            response.status == 409 && f.state(issue, true)?[issue::STATUS] == issue::BLOCKED,
            "the Paperclip checkout guard did not refuse the observer on the blocked issue",
        )?;
        log("QUEUE_OBSERVER_DENIED by Paperclip checkout; no fixture command started")?;
        2
    } else {
        let code = text(&response.body["error"], "code")?;
        log(format!(
            "QUEUE_OBSERVER_DENIED by OpenBoard HTTP {} code={code}; epoch=1",
            response.status
        ))?;
        check(
            response.status == 409 && code == "task_finished",
            "OpenBoard did not refuse a claim of a failed task",
        )?;
        1
    };

    let mut reads = 0;
    while Instant::now() < deadline {
        no_start(false)?;
        let snapshot = observer.task()?;
        check(
            snapshot["epoch"] == epoch,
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

    if reads == 0 {
        return Err(inconclusive(format!(
            "harness used the {observation}s observation budget before it could read the OpenBoard task"
        )));
    }
    log(format!(
        "QUEUE_OBSERVER_WINDOW {observation}s reads={reads} epoch={epoch}; no new command"
    ))?;
    no_start(true)?;
    Ok(epoch)
}

pub(super) fn free(f: &Fixture, queue: &board::Queue) -> Result<()> {
    let mut failures = Vec::new();
    for candidate in FreeCall::ALL {
        let label = candidate.label();
        match free_candidate(f, queue, candidate)? {
            Some(reason) => {
                log(format!("FREE_CANDIDATE {label}: FAIL: {reason}"))?;
                failures.push(format!("{label}: {reason}"));
            }
            None => log(format!("FREE_CANDIDATE {label}: PASS"))?,
        }
    }

    check(failures.len() < FreeCall::ALL.len(), &failures.join("; "))
}

// Each supported call gets a new issue and a new Board task. A refusal is not a harness error.
fn free_candidate(
    f: &Fixture,
    queue: &board::Queue,
    candidate: FreeCall,
) -> Result<Option<String>> {
    let label = candidate.label();
    let agent = f.agent(label, AgentMode::Hang, 90, "")?;
    let issue = f.issue(&agent, label)?;
    let active = f.active(&issue)?;
    board::held_claim(f, queue, &active)?;
    let observer = queue.contend(&issue)?;
    recover_kill(f, &active)?;
    let old_epoch = observe_killed(f, &active, &observer)?;

    let before = wait(60, "Board task to settle without starting work", || {
        let row = observer.task()?;
        check(
            row["epoch"] == old_epoch && f.start_counts(&issue, false)? == (1, 1),
            "the task replayed before the explicit free call",
        )?;
        Ok((matches!(row["state"].as_str(), Some("ready" | "failed"))
            && f.state(&issue, false)?[issue::STATUS] == issue::BLOCKED)
            .then_some(row))
    })?;
    let task = board::task_id(&f.scratch, &issue)?;

    log(format!(
        "FREE_BEFORE candidate={label} issue={issue} run={} task={task} state={} epoch={old_epoch}; no replay",
        active.run_id, before["state"]
    ))?;
    let (method, path, body) = candidate.request(&issue, &agent, &active.run_id);
    let end = Instant::now() + Duration::from_secs(FREE_WAIT_SECS);
    let response = request(&f.board, method, &path, Some(&body), &[], true)?;
    if !(200..300).contains(&response.status) {
        return Ok(Some(format!(
            "Paperclip refused the single free call (HTTP {})",
            response.status
        )));
    }

    let mut next = None;
    while Instant::now() < end {
        if next.is_none() {
            next = find_new_run(f, &issue, &active.run_id)?;
        }
        thread::sleep(Duration::from_secs(1));
    }

    let row = observer.task()?;
    let (starts, runs) = f.start_counts(&issue, true)?;
    log(format!(
        "FREE_AFTER candidate={label} issue={issue} task={task} state={} epoch={} runs={runs} starts={starts}",
        row["state"], row["epoch"]
    ))?;

    if before["state"] == "failed" && row["state"] == "failed" {
        log_wake(f, &issue)?;
        let wake = if runs > 1 {
            "Paperclip created a new run"
        } else {
            "Paperclip did not create a new run"
        };
        return Ok(Some(format!(
            "one free call did not reopen the terminal OpenBoard task within {FREE_WAIT_SECS}s; {wake}"
        )));
    }
    let Some(next) = next else {
        log_wake(f, &issue)?;
        let reason = if runs == 1 && row["epoch"] == old_epoch {
            "one free call did not wake a new Paperclip run"
        } else {
            "one free call did not start the OpenBoard command"
        };
        return Ok(Some(format!("{reason} within {FREE_WAIT_SECS}s")));
    };
    let new_epoch = old_epoch + 1;
    if (starts, runs) != (2, 2)
        || row["state"] != "claimed"
        || row["epoch"] != new_epoch
        || !board::is_worker(&text(&row["claim"], "actor")?)
    {
        return Ok(Some(
            "one free call did not produce exactly one new claim and command start".into(),
        ));
    }
    log(format!(
        "FREE_CALL {method} {path}; task={task} claim_epoch={new_epoch} started run={next}"
    ))?;
    Ok(None)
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
    check(
        entry,
        &format!(
            "flow-wrap hang settlement did not show in Needs you within {RECOVERY_WAIT_SECS}s"
        ),
    )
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

pub(super) fn restart_board(server: &Server, f: &Fixture, queue: &mut board::Queue) -> Result<()> {
    let name = "restart-board";
    let agent = f.agent(name, AgentMode::HeldExit0, 45, "")?;
    let issue = f.issue_with_queue(&agent, name, Some(queue))?;
    let active = match f.active(&issue) {
        Err(error) => {
            for row in f.runs(&issue, false)? {
                check_hold_budget(f, &text(&row, "id")?)?;
            }
            return Err(error);
        }
        Ok(active) => active,
    };
    let result = restart_held_board(server, f, queue, &active);
    check_hold_budget(f, &active.run_id)?;
    result
}

fn check_hold_budget(f: &Fixture, run: &str) -> Result<()> {
    if board::hold_expired_path(&f.scratch, run).try_exists()? {
        return Err(inconclusive(format!(
            "harness did not release the held payload within its {}s OpenBoard restart budget",
            board::HOLD_SECS
        )));
    }
    Ok(())
}

fn restart_held_board(
    server: &Server,
    f: &Fixture,
    queue: &mut board::Queue,
    active: &RunFile,
) -> Result<()> {
    let issue = &active.issue_id;
    board::held_claim(f, queue, active)?;
    let worker = queue.scoped_worker(issue)?;
    let before = worker.task()?;
    queue.restart()?;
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
    check(
        f.observe_starts(issue)? == (1, 1),
        "unexpected command start or adapter run after OpenBoard restart",
    )?;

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
