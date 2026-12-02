use super::{
    AgentMode, FREE_WAIT_SECS, FreeCall, HANG_LIMIT_SECS, RECOVERY_WAIT_SECS, checkout,
    find_new_run, has_time_limit_comment, log_group_gone, log_wake, no_repeat, recover_kill, start,
};
use crate::{
    RUNNING_STATUS, Result, api_url, array, board, check,
    fixture::{BoardAdapterEnded, Fixture, Server, group_gone},
    get, inconclusive, log, request, text, wait,
};
use paperclip_flow::{
    paperclip::{issue, path_id},
    runfile::{self, RunFile},
};
use std::{
    fs, io, thread,
    time::{Duration, Instant},
};

const HELD_LIMIT_SECS: u64 = board::HOLD_SECS + 25;
const HELD_SETTLE_SECS: u64 = 20;

pub(super) fn candidate(f: &Fixture, queue: &board::Queue, name: &str) -> Result<()> {
    let issue = start(f, name, AgentMode::HeldExit0, HELD_LIMIT_SECS)?;
    let active = active_with_budget(f, &issue, |ended| check_hold_budget(f, &ended.run))?;
    held_claim_with_budget(f, queue, &active, || check_hold_budget(f, &active.run_id))?;

    release(f, &active.run_id)?;
    wait(HELD_SETTLE_SECS, "vb to settle the claim", || {
        let task = queue.task(&issue)?;
        check_hold_budget(f, &active.run_id)?;
        Ok((task["state"] == "completed").then_some(()))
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

    let observation = f.observation_secs();
    let response = observer.claim(observation + board::LEASE_SECS)?;

    let epoch = if state == "ready" {
        let status = response.status;
        let claimed = response.require_success().map_err(|_| {
            io::Error::other(format!("OpenBoard observer claim returned HTTP {status}"))
        })?;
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

        log(
            "QUEUE_OBSERVER_DENIED: Paperclip refused the harness checkout; no fixture command started",
        )?;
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

    let start = Instant::now();
    let deadline = start + Duration::from_secs(observation);
    let max_gap = Duration::from_secs(f.settings.tick_secs);
    let mut latest = start;
    let mut reads = 0;
    loop {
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

        let sample = Instant::now();
        if sample.duration_since(latest) >= max_gap {
            return Err(inconclusive(format!(
                "harness did not finish an observation read within a {}s scheduler tick",
                max_gap.as_secs()
            )));
        }
        reads += 1;
        latest = sample;
        if sample >= deadline {
            break;
        }
        thread::sleep(Duration::from_secs(1).min(deadline.saturating_duration_since(sample)));
    }

    log(format!(
        "QUEUE_OBSERVER_WINDOW {observation}s reads={reads} epoch={epoch}; no new command"
    ))?;
    no_start(true)?;
    Ok(epoch)
}

pub(super) fn free(f: &Fixture, queue: &board::Queue) -> Result<()> {
    let mut failures = Vec::new();
    for call in FreeCall::ALL {
        let label = call.label();
        match free_candidate(f, queue, call)? {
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
fn free_candidate(f: &Fixture, queue: &board::Queue, call: FreeCall) -> Result<Option<String>> {
    let label = call.label();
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
    let (method, path, body) = call.request(&issue, &agent, &active.run_id);
    let end = Instant::now() + Duration::from_secs(FREE_WAIT_SECS);
    let response = request(&f.board, method, &path, Some(&body), &[], true)?;
    let status = response.status;
    if response.require_success().is_err() {
        return Ok(Some(format!(
            "Paperclip refused the single free call (HTTP {status})"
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
        let mut checked_out = false;
        for run in f.runs(&issue, false)? {
            let run = text(&run, "id")?;
            if run != active.run_id
                && board::checked_out_path(&f.scratch, path_id(&run)?).try_exists()?
            {
                checked_out = true;
            }
        }

        let reason = if runs == 1 && row["epoch"] == old_epoch {
            "one free call did not wake a new Paperclip run"
        } else if runs == 1 {
            "OpenBoard changed the claim epoch without a new Paperclip run"
        } else if !checked_out {
            "the new Paperclip run did not record a successful checkout"
        } else {
            "one free call did not start the OpenBoard command after Paperclip checkout"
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

pub(super) fn hang_active(f: &Fixture, queue: &board::Queue, issue: &str) -> Result<RunFile> {
    let active = active_with_budget(f, issue, |ended| check_active_hang_budget(f, issue, ended))?;
    held_claim_with_budget(f, queue, &active, || {
        check_hang_claim_budget(runfile::unix_secs(), active.deadline_unix_secs)
    })?;
    Ok(active)
}

fn check_hang_claim_budget(now: u64, deadline: u64) -> Result<()> {
    // flow-wrap can release the claim before the time-limit comment is visible.
    if now >= deadline {
        return Err(inconclusive(format!(
            "harness did not verify the held OpenBoard claim before the {HANG_LIMIT_SECS}s flow-wrap hang limit"
        )));
    }
    Ok(())
}

fn check_active_hang_budget(f: &Fixture, issue: &str, ended: &BoardAdapterEnded) -> Result<()> {
    let run = &ended.run;
    let path = runfile::path(&f.scratch, run)?;
    let record = match RunFile::read(&path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => RunFile::read(&runfile::settled(&path))?,
        result => result?,
    };
    check(
        record.issue_id == issue
            && &record.run_id == run
            && record.api_url.starts_with(&api_url(f.settings.api_port)),
        "unexpected run record identity",
    )?;

    let now = runfile::unix_secs();
    if now < record.deadline_unix_secs
        || !has_time_limit_comment(array(&f.comments(issue, false)?)?)
    {
        return Ok(());
    }
    if !ended.payload_started {
        return Err(inconclusive(format!(
            "vb did not start the payload within the {HANG_LIMIT_SECS}s flow-wrap hang limit"
        )));
    }
    check_hang_claim_budget(now, record.deadline_unix_secs)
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
    await_restart_group(active.pgid, "Paperclip")?;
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

fn await_restart_group(pgid: i32, component: &str) -> Result<()> {
    let what = format!("process group to clear after {component} restart");
    wait(60, &what, || Ok(group_gone(pgid)?.then_some(())))?;
    log_group_gone(pgid)
}

pub(super) fn restart_board(server: &Server, f: &Fixture, queue: &mut board::Queue) -> Result<()> {
    let name = "restart-board";
    let agent = f.agent(name, AgentMode::HeldExit0, HELD_LIMIT_SECS, "")?;
    let issue = f.issue_with_queue(&agent, name, Some(queue))?;
    let active = active_with_budget(f, &issue, |ended| check_hold_budget(f, &ended.run))?;
    restart_held_board(server, f, queue, &active)
}

fn active_with_budget(
    f: &Fixture,
    issue: &str,
    guard: impl FnOnce(&BoardAdapterEnded) -> Result<()>,
) -> Result<RunFile> {
    guard_late_error(f.active(issue), |error| {
        if let Some(ended) = error
            .get_ref()
            .and_then(|cause| cause.downcast_ref::<BoardAdapterEnded>())
        {
            guard(ended)?;
        }
        Ok(())
    })
}

fn held_claim_with_budget(
    f: &Fixture,
    queue: &board::Queue,
    active: &RunFile,
    guard: impl FnOnce() -> Result<()>,
) -> Result<()> {
    guard_late_error(board::held_claim(f, queue, active), |error| {
        if board::ClaimNotHeld::after_release(error) {
            guard()?;
        }
        Ok(())
    })
}

fn guard_late_error<T>(
    result: Result<T>,
    guard: impl FnOnce(&io::Error) -> Result<()>,
) -> Result<T> {
    if let Err(error) = &result {
        log(format!("original observation error: {error}"))?;
        guard(error)?;
    }
    result
}

fn release(f: &Fixture, run: &str) -> Result<()> {
    check_hold_budget(f, run)?;
    fs::File::create(board::finish_path(&f.scratch, run))?;
    Ok(())
}

fn check_hold_budget(f: &Fixture, run: &str) -> Result<()> {
    if board::hold_expired_path(&f.scratch, run).try_exists()? {
        return Err(inconclusive(format!(
            "harness did not release the held payload within its {}s budget",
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
    held_claim_with_budget(f, queue, active, || check_hold_budget(f, &active.run_id))?;
    let worker = queue.scoped_worker(issue)?;
    let before = worker.task()?;
    queue
        .restart()
        .map_err(|error| io::Error::other(format!("OpenBoard restart failed: {error}")))?;
    server.listeners(false)?;

    let after = worker.task()?;
    check(
        after["epoch"] == 1,
        &format!(
            "OpenBoard restart changed the claim epoch to {}",
            after["epoch"]
        ),
    )?;
    let state = text(&after, "state")?;
    guard_late_error(
        check(
            state == "claimed",
            &format!("OpenBoard restart left the claim in state {state}"),
        ),
        |_| {
            if matches!(state.as_str(), "ready" | "failed") {
                check_hold_budget(f, &active.run_id)
            } else {
                Ok(())
            }
        },
    )?;
    let actor = text(&after["claim"], "actor")?;
    check(
        before["claim"]["actor"] == actor,
        "OpenBoard restart changed the claim actor",
    )?;

    let run = get(
        &f.board,
        &format!("/api/heartbeat-runs/{}", active.run_id),
        true,
    )?;
    guard_late_error(
        check(
            run["status"] == RUNNING_STATUS,
            &format!(
                "Paperclip worker did not stay running during OpenBoard restart (status {})",
                run["status"]
            ),
        ),
        |_| check_hold_budget(f, &active.run_id),
    )?;
    log(format!(
        "OPENBOARD_HELD_AFTER_RESTART issue={issue} run={} epoch=1 actor={actor}",
        active.run_id
    ))?;

    release(f, &active.run_id)?;
    wait(
        HELD_SETTLE_SECS,
        "same scoped worker to complete after OpenBoard restart",
        || {
            let task = worker.task()?;
            check_hold_budget(f, &active.run_id)?;
            Ok((task["state"] == "completed").then_some(()))
        },
    )?;
    await_restart_group(active.pgid, "OpenBoard")?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn released_hang_claim_at_the_deadline_is_inconclusive() {
        assert!(check_hang_claim_budget(9, 10).is_ok());
        let error = check_hang_claim_budget(10, 10).unwrap_err();
        assert!(matches!(
            crate::error_verdict(&error),
            crate::ErrorVerdict::Inconclusive
        ));
    }
}
