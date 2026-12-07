use super::{
    Args, PROGRAM,
    boundary::Publish,
    git::RUN_REF_PREFIX,
    publish::{self, Bundled, PublishStep, Publisher},
};
use paperclip_flow::{
    group, runfile,
    runfile::{LockedRun, Outcome, RunFile, Settlement, field, unix_secs},
};
use serde_json::{Value, json};
use std::{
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

pub(super) const EXEC_GATED: &str = "--exec-gated";
const GATE_OPEN: u8 = b'1';
// The fixed descriptor numbers that a gated step gets, in one place, because spawn_gated moves
// each one in turn and two equal numbers would leave only the last: the gate, git's https
// login for github.com (the push only), and `publish.lock`, so the lock outlives a flow-wrap
// that dies (the push only).
const GATE_FD: i32 = 3;
pub(super) const TOKEN_FD: i32 = 4;
pub(super) const LOCK_FD: i32 = 5;
const CANNOT_EXECUTE: u8 = 127;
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

/// Stop every process of the agent's box, also one that left the command's group (setsid). The
/// group stop comes first; this finds the rest by their sandbox.
pub(super) fn stop_box(plan: &Publish) -> io::Result<()> {
    group::stop_boxed(&plan.run)
}

/// Stop the agent's group and, if it started, the push step's group, and reap both leaders. Both
/// stops run before an error of either one returns.
pub(super) fn stop_and_reap(
    mut child: Child,
    publisher: Option<Publisher>,
) -> io::Result<(ExitStatus, Option<ExitStatus>)> {
    let command = group::stop(&child);
    let publish = publisher.map(|mut publisher| {
        let stopped = group::stop(&publisher.child);
        let _ = publisher.child.kill();
        stopped.and(publisher.child.wait())
    });

    command?;
    Ok((child.wait()?, publish.transpose()?))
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

pub(super) fn run_commands(
    args: &Args,
    path: &Path,
    record: &mut RunFile,
    deadline: Instant,
    publish: &mut PublishStep,
    result: &mut Settlement,
    reported_stop_claim_error: &mut bool,
) -> Result<(), Failure> {
    result.command_result = "command exit not observed".into();
    let cmd = wait_recorded(path, record, record.pgid, deadline)
        .map_err(|cause| format!("command: {cause}"))?
        .ok_or_else(|| format!("command hit the time limit of {} s", args.limit))?;

    result.command_result = describe_exit(cmd);
    result.exit_code = cmd.code();
    if !cmd.success() {
        return Err(format!("command: {}", result.command_result).into());
    }

    // What the agent left running stops before any publish step: its group, and then each
    // process of its box that left the group. The bundle step runs in the same box, so the sweep
    // runs again after it. The take and the push run outside the box, so no process of the box is
    // alive while the trusted clone takes its work or the push holds the login.
    let plan = publish.plan;
    let sweep = || {
        stop_box(plan)
            .map_err(|_| "the processes of the agent's box could not be stopped".to_owned())
    };
    group::stop(publish.command)
        .map_err(|_| "command: its other processes could not be stopped".to_owned())?;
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

/// A refused start: `(kind, cause)`. The run settles `not_started` and starts nothing.
pub(super) type Refusal = (&'static str, &'static str);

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

fn report_start_error(reason: &'static str, error: io::Error) -> &'static str {
    eprintln!("{PROGRAM}: {reason} ({})", error.kind());
    reason
}

/// A process that flow-wrap starts behind the gate, in a new session: the agent's command, the
/// bundle step and the push. With no controlling terminal it cannot open the owner's terminal
/// through /dev/tty, and its session leader leads its group, so the group stop reaches it.
pub(super) struct Gated<'a> {
    /// The command, with its `sandbox-exec` start.
    pub(super) command: &'a [OsString],
    /// Its whole environment.
    pub(super) env: &'a [(OsString, OsString)],
    pub(super) cwd: &'a Path,
    pub(super) stdin: Stdio,
    pub(super) stdout: Stdio,
    pub(super) stderr: Stdio,
    /// Descriptors that it gets at fixed numbers, as `(open descriptor, number)`.
    pub(super) fds: Vec<(RawFd, RawFd)>,
}

/// The most descriptors that a gated process gets at fixed numbers, with the gate.
const MAX_FDS: usize = 3;
/// Above every fixed number, for the copies made before the moves; low, so a small descriptor
/// limit still allows it.
const FD_FLOOR: RawFd = 10;

pub(super) fn spawn_gated(gated: Gated) -> Result<(Child, UnixStream), &'static str> {
    let (gate, receiver) = UnixStream::pair().map_err(|error| {
        report_start_error("command could not start: socket pair failed", error)
    })?;
    let program = env::current_exe().map_err(|error| {
        report_start_error(
            "command could not start: wrapper executable unavailable",
            error,
        )
    })?;

    let mut fds = [(-1, -1); MAX_FDS];
    if gated.fds.len() >= MAX_FDS {
        return Err("command could not start: too many descriptors");
    }
    fds[0] = (receiver.as_raw_fd(), GATE_FD);
    fds[1..=gated.fds.len()].copy_from_slice(&gated.fds);

    let mut child = Command::new(program);
    child
        .arg(EXEC_GATED)
        .args(gated.command)
        .current_dir(gated.cwd)
        .env_clear()
        .envs(gated.env.iter().map(|(name, value)| (name, value)))
        .stdin(gated.stdin)
        .stdout(gated.stdout)
        .stderr(gated.stderr);

    // SAFETY: the child only calls setsid, fcntl and dup2, which are async-signal-safe, on
    // descriptors that are open through spawn, and touches no memory it allocates.
    unsafe {
        child.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }

            // Copy each descriptor above every fixed number first, so no move overwrites a
            // descriptor that a later move reads. The copies close at exec.
            let mut copies = [-1; MAX_FDS];
            for (copy, (fd, _)) in copies.iter_mut().zip(fds) {
                if fd >= 0 {
                    *copy = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, FD_FLOOR);
                    if *copy == -1 {
                        return Err(io::Error::last_os_error());
                    }
                }
            }

            for (copy, (_, number)) in copies.into_iter().zip(fds) {
                if copy >= 0 && libc::dup2(copy, number) == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        })
    };

    let child = child
        .spawn()
        .map_err(|error| report_start_error("command could not start: spawn failed", error))?;
    Ok((child, gate))
}

/// Let a gated process run its command.
pub(super) fn release(gate: &mut impl Write) -> io::Result<()> {
    gate.write_all(&[GATE_OPEN])
}

pub(super) fn exec_gated(command: Vec<OsString>) -> ExitCode {
    let Some((program, args)) = command.split_first() else {
        eprintln!("flow-wrap: gated command is missing");
        return ExitCode::from(CANNOT_EXECUTE);
    };

    let mut ready = 0_u8;
    // SAFETY: read accepts an invalid descriptor and the buffer holds one writable byte.
    let count = unsafe { libc::read(GATE_FD, (&mut ready as *mut u8).cast(), 1) };
    if count != 1 || ready != GATE_OPEN {
        eprintln!("flow-wrap: command startup gate failed");
        return ExitCode::from(CANNOT_EXECUTE);
    }

    // SAFETY: this internal child owns the startup descriptor and no longer needs it.
    unsafe {
        libc::close(GATE_FD);
    }

    let error = Command::new(program).args(args).exec();
    match error.kind() {
        io::ErrorKind::NotFound => eprintln!("flow-wrap: command not found"),
        io::ErrorKind::PermissionDenied => {
            eprintln!("flow-wrap: command is not executable or permission was denied");
        }
        kind => eprintln!("flow-wrap: could not execute command ({kind})"),
    }
    ExitCode::from(CANNOT_EXECUTE)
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
