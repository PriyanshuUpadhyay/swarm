use super::{
    Args, PROGRAM,
    boundary::Publish,
    git::RUN_REF_PREFIX,
    publish::{self, Bundled, PublishStep, Publisher},
    switch::{self, Attempt},
};
use paperclip_flow::{
    agent_user::{self, GATE_FD, GATE_OPEN},
    group, runfile,
    runfile::{LockedRun, Outcome, RunFile, Settlement, field, unix_secs},
};
use serde_json::{Value, json};
use std::{
    borrow::Cow,
    env,
    ffi::OsString,
    io::{self, Write},
    os::{
        fd::{AsRawFd, RawFd},
        unix::{
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::Path,
    process::{Child, Command, ExitCode, ExitStatus, Stdio},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

#[path = "gated.rs"]
mod gated;
pub(super) use gated::{EXEC_GATED, Gated, LOCK_FD, TOKEN_FD, exec_gated, release, spawn_gated};
pub(super) const STEP: Duration = Duration::from_millis(100);
pub(super) const FLOW_STOPPED: &str = "Not started: flow is stopped";
pub(super) const SIGNALLED: &str = "flow-wrap was told to stop (SIGTERM or SIGINT)";
/// The publish steps' own time limit, from the end of the agent's command: the bundle step,
/// the fetch and the push share it, so an agent that uses its whole limit still leaves them
/// time. The run record's deadline adds it.
pub(super) const PUBLISH_LIMIT: Duration = Duration::from_secs(300);
const RUN_FILE_UPDATE_FAILED: &str = "run file update failed";
const NOTHING_TO_PUBLISH: &str = "nothing to publish: the agent changed nothing";

static STOP_SIGNAL: AtomicBool = AtomicBool::new(false);

extern "C" fn note_stop_signal(_: libc::c_int) {
    STOP_SIGNAL.store(true, Ordering::Relaxed);
}

/// Paperclip ends a run that hits its timeout with SIGTERM, and an owner presses Ctrl-C during
/// approve-push. flow-wrap then stops what it started and cleans up; the default action would
/// end it at once.
pub(super) fn catch_stop_signals() {
    for signal in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
        unsafe {
            libc::signal(signal, note_stop_signal as *const () as libc::sighandler_t);
        }
    }
}

pub(super) fn stop_signalled() -> bool {
    STOP_SIGNAL.load(Ordering::Relaxed)
}

/// Stop every process of the agent's box, also one that left the command's group (setsid), as
/// the agent user: the owner cannot signal its processes.
pub(super) fn stop_box(plan: &Publish) -> io::Result<()> {
    agent_user::sweep(&plan.run)
}

/// Stop a step that runs as the agent user, such as the agent's command or the bundle step, and
/// do not reap it. The step's leader is sudo, the owner's child, which relays a TERM to its
/// command; after group::TERM_GRACE the agent side kills what is left of the run's box. The
/// sweep runs also when the TERM or the wait fails, because it is what ends every boxed process.
pub(super) fn stop_agent_step(child: &Child, run: &Path) -> io::Result<()> {
    let termed = group::term_child(child);
    let swept = agent_user::sweep(run);
    termed.and(swept)
}

/// Kill a step's leader if it still runs, and reap it.
pub(super) fn reap(child: &mut Child) -> io::Result<ExitStatus> {
    let _ = child.kill();
    child.wait()
}

/// Stop the agent's command and, if it started, the push step's group, and reap both leaders.
/// Both stops run before an error of either one returns.
pub(super) fn stop_and_reap(
    mut child: Child,
    publisher: Option<Publisher>,
    run: &Path,
) -> io::Result<(ExitStatus, Option<ExitStatus>)> {
    let command = stop_agent_step(&child, run);
    let publish = publisher.map(|mut publisher| {
        let stopped = group::stop(&publisher.child);
        stopped.and(reap(&mut publisher.child))
    });

    command?;
    // sudo ends once its command has; a sudo that still runs has nothing left to relay.
    Ok((reap(&mut child)?, publish.transpose()?))
}

/// Why a run did not finish its steps: the cause, and the Needs-you kind when it is not the
/// usual `failed`.
pub(super) struct Failure {
    pub(super) cause: String,
    pub(super) kind: Option<&'static str>,
}

impl From<String> for Failure {
    fn from(cause: String) -> Self {
        Self { cause, kind: None }
    }
}

impl From<&'static str> for Failure {
    fn from(cause: &'static str) -> Self {
        cause.to_owned().into()
    }
}

fn not_stopped() -> Result<(), String> {
    if stop_signalled() {
        return Err(SIGNALLED.into());
    }
    Ok(())
}

/// Wait for the agent's command and run the publish steps. A claude or codex attempt that ends
/// on a usage limit continues on another account within the same deadline.
pub(super) fn run_commands(
    args: &Args,
    path: &Path,
    record: &mut RunFile,
    publish: &mut PublishStep,
    result: &mut Settlement,
    reported_stop_claim_error: &mut bool,
    attempt: &mut Attempt,
) -> Result<(), Failure> {
    loop {
        result.command_result = "command exit not observed".into();
        let cmd = wait_recorded(path, record, record.pgid, attempt.deadline)
            .map_err(|cause| format!("command: {cause}"))?
            .ok_or_else(|| format!("command hit the time limit of {} s", args.limit))?;

        result.command_result = describe_exit(cmd);
        result.exit_code = cmd.code();
        if cmd.success() {
            break;
        }
        let run = switch::Run {
            plan: publish.plan,
            path,
            state: &args.state,
            record,
            reported_stop_claim_error,
        };
        let failed = format!("command: {}", result.command_result);
        attempt.after_failure(run, failed)?;
    }

    // What the agent left running stops before any publish step: each process of its box, as
    // the agent user. The bundle step runs in the same box, so the sweep runs again after it. The
    // take and the push run outside the box, so no process of the box is alive while the trusted
    // clone takes its work or the push holds the login.
    let plan = publish.plan;
    let sweep = || {
        stop_box(plan)
            .map_err(|_| "the processes of the agent's box could not be stopped".to_owned())
    };
    sweep()?;
    not_stopped()?;

    let run_id = record.run_id.clone();
    let deadline = Instant::now() + PUBLISH_LIMIT;
    if publish::bundle(
        plan,
        record,
        path,
        deadline,
        &args.state,
        reported_stop_claim_error,
    )? == Bundled::NothingNew
    {
        result.cause = NOTHING_TO_PUBLISH.into();
        result.publish_result = Some(NOTHING_TO_PUBLISH.into());
        return Ok(());
    }

    sweep()?;
    not_stopped()?;
    let remote = publish::take(plan, &run_id, deadline, result)?;
    not_stopped()?;
    let running = publish.running.insert(Publisher::spawn(
        &plan.push,
        &remote,
        record,
        &args.state,
        path,
        deadline,
        reported_stop_claim_error,
    )?);

    result.publish_result = Some("push exit not observed".into());
    let status = wait_recorded(path, record, running.child.id() as i32, deadline)
        .map_err(|cause| format!("push: {cause}"))?
        .ok_or_else(|| {
            format!(
                "push hit the publish time limit of {} s; the work is kept in {RUN_REF_PREFIX}{run_id}",
                PUBLISH_LIMIT.as_secs()
            )
        })?;

    let described = describe_exit(status);
    result.publish_result = Some(described.clone());
    running.observe_exit(path, &args.state, &record.run_id, reported_stop_claim_error)?;

    if !status.success() {
        return Err(format!("push to {} failed ({described})", remote.name).into());
    }
    Ok(())
}

pub(super) fn required_active_record(guard: &LockedRun) -> Result<Value, &'static str> {
    active_record(guard)
        .map_err(|_| RUN_FILE_UPDATE_FAILED)?
        .ok_or("no active run record")
}

pub(super) fn active_record(guard: &LockedRun) -> io::Result<Option<Value>> {
    if guard.settled()?.is_some() {
        return Ok(None);
    }
    Ok(guard
        .active()?
        .filter(|record| record[field::SETTLED].is_null()))
}

pub(super) fn apply_stop_claim(
    guard: &LockedRun,
    state: &Path,
    run_id: &str,
    during_publish: bool,
    result: &mut Settlement,
    reported_stop_claim_error: &mut bool,
) {
    if guard.owner_stop_claimed(PROGRAM, state, run_id, reported_stop_claim_error) {
        result.apply_owner_stop(during_publish);
    }
}

/// A refused start: `(kind, cause)`. The run settles `not_started` and starts nothing. Only the
/// account steps name a cause that is built at run time, such as each tried account.
pub(super) type Refusal = (&'static str, Cow<'static, str>);

/// A refused start of `kind` with a fixed cause.
pub(super) fn refusal(kind: &'static str, cause: &'static str) -> Refusal {
    (kind, cause.into())
}

pub(super) enum StartError {
    /// The command could not start; the run settles `blocked`.
    Failed(&'static str),
    /// A boundary check refused the start.
    Refused(Refusal),
}

pub(super) fn spawn_unless_stopped<T>(
    state: &Path,
    spawn: impl FnOnce() -> Result<T, StartError>,
) -> Result<T, (Settlement, Option<&'static str>)> {
    if runfile::is_stopped(state) {
        return Err((Settlement::new(Outcome::NotStarted, FLOW_STOPPED), None));
    }
    if stop_signalled() {
        return Err((Settlement::new(Outcome::NotStarted, SIGNALLED), None));
    }
    spawn().map_err(|error| match error {
        StartError::Failed(cause) => (Settlement::new(Outcome::Blocked, cause), None),
        StartError::Refused((kind, cause)) => {
            eprintln!("{PROGRAM}: {cause}");
            (Settlement::new(Outcome::NotStarted, cause), Some(kind))
        }
    })
}

pub(super) fn open_gate(
    state: &Path,
    guard: &LockedRun,
    record: &mut Value,
    cwd: &Path,
    gate: &mut impl Write,
) -> Result<(), Settlement> {
    record[field::WORKSPACE] = json!(cwd);
    record[field::CMD_STARTED] = json!(unix_secs());
    guard
        .write_active(record)
        .map_err(|_| Settlement::new(Outcome::Blocked, "command start could not be recorded"))?;

    if runfile::is_stopped(state) {
        return Err(Settlement::new(Outcome::NotStarted, FLOW_STOPPED));
    }
    release(gate).map_err(|_| {
        Settlement::new(
            Outcome::Blocked,
            "command could not start: startup gate failed",
        )
    })
}

pub(super) fn describe_exit(status: ExitStatus) -> String {
    if let Some(code) = status.code() {
        format!("exit {code}")
    } else if let Some(signal) = status.signal() {
        let name = match signal {
            libc::SIGKILL => "SIGKILL",
            libc::SIGTERM => "SIGTERM",
            libc::SIGINT => "SIGINT",
            _ => return format!("killed by signal {signal}"),
        };
        format!("killed by {name}")
    } else {
        "command exit not observed".into()
    }
}

pub(super) fn find_member(members: &[group::Member], pid: i32) -> Option<group::Member> {
    members.iter().copied().find(|member| member.pid == pid)
}

pub(super) fn wait_recorded(
    path: &Path,
    record: &mut RunFile,
    pid: i32,
    deadline: Instant,
) -> Result<Option<ExitStatus>, &'static str> {
    loop {
        let mut live = group::members(record.pgid)
            .map_err(|_| "group listing failed")?
            .known;

        // Keep the original leader identity even while it is an unreaped zombie.
        if let Some(leader) = find_member(&record.group_members, record.pgid)
            && find_member(&live, record.pgid).is_none()
        {
            live.push(leader);
            live.sort_unstable_by_key(|member| member.pid);
        }

        if live != record.group_members {
            let guard =
                LockedRun::acquire(path.to_path_buf()).map_err(|_| "run lock unavailable")?;
            let mut data = required_active_record(&guard)?;
            record.group_members = live;
            data[field::GROUP_MEMBERS] = record.members_json();
            guard
                .write_active(&data)
                .map_err(|_| RUN_FILE_UPDATE_FAILED)?;
        }

        if Instant::now() >= deadline {
            return Ok(None);
        }

        if stop_signalled() {
            return Err(SIGNALLED);
        }

        if let Some(status) = group::wait(pid, deadline.min(Instant::now() + STEP))
            .map_err(|_| "waiting for process exit failed")?
        {
            return Ok(Some(status));
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    pub(in super::super) struct TestState(pub(in super::super) std::path::PathBuf);

    impl TestState {
        pub(in super::super) fn new() -> Self {
            static SERIAL: AtomicUsize = AtomicUsize::new(0);
            let path = env::temp_dir().join(format!(
                "pcflow-wrap-{}-{}",
                std::process::id(),
                SERIAL.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(runfile::dir(&path)).unwrap();
            Self(path)
        }
    }

    impl Drop for TestState {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn stopped_flow_prevents_spawn_and_rechecks_before_the_gate() {
        let state = TestState::new();
        let stopped = state.0.join("stopped.json");
        std::fs::write(&stopped, "{}").unwrap();
        let first = spawn_unless_stopped::<()>(&state.0, || panic!("spawn called while stopped"));
        assert!(matches!(first, Err((result, None)) if result.outcome == Outcome::NotStarted));
        std::fs::remove_file(&stopped).unwrap();

        let path = runfile::path(&state.0, "run").unwrap();
        let guard = LockedRun::acquire(path).unwrap();
        let gate = spawn_unless_stopped(&state.0, || Ok(Vec::new()));
        let mut gate = gate.ok().unwrap();
        std::fs::write(stopped, "{}").unwrap();

        let refused = open_gate(&state.0, &guard, &mut json!({}), &state.0, &mut gate);
        assert!(matches!(refused, Err(result) if result.outcome == Outcome::NotStarted));
        assert!(gate.is_empty());
    }

    #[test]
    fn cmd_start_is_saved_before_gate_opens() {
        struct Gate<'a> {
            run: &'a LockedRun,
            opened: bool,
        }

        impl Write for Gate<'_> {
            fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
                let saved = self.run.active()?.expect("active run missing");
                assert!(saved[field::CMD_STARTED].is_u64());
                self.opened = true;
                Ok(bytes.len())
            }

            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }

        let state = TestState::new();
        let path = runfile::path(&state.0, "run").unwrap();
        let guard = LockedRun::acquire(path).unwrap();
        let mut record = json!({(field::CMD_STARTED): null});
        guard.write_active(&record).unwrap();

        let mut gate = Gate {
            run: &guard,
            opened: false,
        };
        assert!(open_gate(&state.0, &guard, &mut record, &state.0, &mut gate).is_ok());
        assert!(gate.opened);
    }
}
