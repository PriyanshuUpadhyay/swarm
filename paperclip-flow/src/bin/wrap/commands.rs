use super::{Args, PROGRAM};
use paperclip_flow::{
    group, lock,
    paperclip::{BOARD_KEY_ENV, adapter_env},
    runfile,
    runfile::{LockedRun, Outcome, RunFile, Settlement, field, unix_secs},
};
use serde_json::{Value, json};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::{
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::Path,
    process::{Child, Command, ExitCode, ExitStatus},
    time::{Duration, Instant},
};

pub(super) const EXEC_GATED: &str = "--exec-gated";
const GATE_OPEN: u8 = b'1';
const GATE_FD: i32 = 3;
const CANNOT_EXECUTE: u8 = 127;
const STEP: Duration = Duration::from_millis(100);
const FLOW_STOPPED: &str = "Not started: flow is stopped";
const RUN_FILE_UPDATE_FAILED: &str = "run file update failed";

pub(super) fn stop_and_reap(
    mut child: Child,
    publisher: Option<Publisher>,
) -> io::Result<(ExitStatus, Option<ExitStatus>)> {
    group::stop(&child)?;
    let publish = publisher
        .map(|mut publisher| publisher.child.wait())
        .transpose()?;
    Ok((child.wait()?, publish))
}

pub(super) fn run_commands(
    args: &Args,
    path: &Path,
    record: &mut RunFile,
    deadline: Instant,
    publish: &mut Option<Publisher>,
    result: &mut Settlement,
    reported_stop_claim_error: &mut bool,
) -> Result<(), String> {
    result.command_result = "command exit not observed".into();
    let cmd = wait_recorded(path, record, record.pgid, deadline)
        .map_err(|cause| format!("command: {cause}"))?
        .ok_or_else(|| format!("command hit the time limit of {} s", args.limit))?;

    result.command_result = describe_exit(cmd);
    result.exit_code = cmd.code();
    if !cmd.success() {
        return Err(format!("command: {}", result.command_result));
    }

    if let Some(script) = &args.publish {
        let running = publish.insert(Publisher::spawn(
            script,
            record,
            &args.state,
            path,
            deadline,
            reported_stop_claim_error,
        )?);

        result.publish_result = Some("publish exit not observed".into());
        let status = wait_recorded(path, record, running.child.id() as i32, deadline)
            .map_err(|cause| format!("publish: {cause}"))?
            .ok_or_else(|| format!("publish command hit the time limit of {} s", args.limit))?;

        let described = describe_exit(status);
        result.publish_result = Some(described.clone());
        running.observe_exit(path, &args.state, &record.run_id, reported_stop_claim_error)?;

        if !status.success() {
            return Err(format!("publish command: {described}"));
        }
    }
    Ok(())
}

pub(super) struct Publisher {
    child: Child,
    _lock: File,
    stop_seen_at_exit: Option<bool>,
}

impl Publisher {
    fn spawn(
        script: &OsStr,
        run: &RunFile,
        state: &Path,
        path: &Path,
        deadline: Instant,
        reported_stop_claim_error: &mut bool,
    ) -> Result<Self, &'static str> {
        let lock = loop {
            let end = deadline.min(Instant::now() + STEP);
            match lock::exclusive(&state.join("publish.lock"), end) {
                Ok(lock) => break lock,
                Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                    let guard = LockedRun::acquire(path.to_path_buf())
                        .map_err(|_| "run lock unavailable")?;
                    live_record(&guard, state, &run.run_id, reported_stop_claim_error)?;
                    if Instant::now() >= deadline {
                        return Err("publish lock wait hit the time limit");
                    }
                }
                Err(_) => return Err("publish lock could not be acquired"),
            }
        };

        let guard = LockedRun::acquire(path.to_path_buf()).map_err(|_| "run lock unavailable")?;
        let mut record = live_record(&guard, state, &run.run_id, reported_stop_claim_error)?;

        if Instant::now() >= deadline {
            return Err("publish command hit the time limit before starting");
        }
        record[field::PUBLISH_STARTED] = json!(unix_secs());
        guard
            .write_active(&record)
            .map_err(|_| "publish start could not be recorded")?;

        let lock_fd = lock.as_raw_fd();
        let mut shell = Command::new("/bin/sh");
        shell
            .arg("-c")
            .arg(script)
            .process_group(run.pgid)
            .env_remove(adapter_env::API_KEY);
        // SAFETY: the child only runs fcntl on the lock descriptor held through spawn.
        unsafe {
            shell.pre_exec(move || inherit_fd(lock_fd));
        }

        let child = match shell.spawn() {
            Ok(child) => child,
            Err(_) => {
                record[field::PUBLISH_STARTED] = Value::Null;
                guard
                    .write_active(&record)
                    .map_err(|_| "publish start record could not be cleared")?;
                return Err("publish command could not start");
            }
        };
        Ok(Self {
            child,
            _lock: lock,
            stop_seen_at_exit: None,
        })
    }

    fn observe_exit(
        &mut self,
        path: &Path,
        state: &Path,
        run_id: &str,
        reported_stop_claim_error: &mut bool,
    ) -> Result<(), &'static str> {
        let guard = LockedRun::acquire(path.to_path_buf()).map_err(|_| "run lock unavailable")?;
        self.stop_seen_at_exit =
            Some(guard.owner_stop_claimed(PROGRAM, state, run_id, reported_stop_claim_error));
        Ok(())
    }

    pub(super) fn stop_during_publish(&self) -> bool {
        self.stop_seen_at_exit.unwrap_or(true)
    }
}

fn live_record(
    guard: &LockedRun,
    state: &Path,
    run_id: &str,
    reported_stop_claim_error: &mut bool,
) -> Result<Value, &'static str> {
    if guard.owner_stop_claimed(PROGRAM, state, run_id, reported_stop_claim_error) {
        return Err("stopped by you");
    }
    required_active_record(guard)
}

fn required_active_record(guard: &LockedRun) -> Result<Value, &'static str> {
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

pub(super) fn spawn_unless_stopped<T>(
    state: &Path,
    spawn: impl FnOnce() -> Result<T, &'static str>,
) -> Result<T, Settlement> {
    if runfile::is_stopped(state) {
        return Err(Settlement::new(Outcome::NotStarted, FLOW_STOPPED));
    }
    spawn().map_err(|cause| Settlement::new(Outcome::Blocked, cause))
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
    gate.write_all(&[GATE_OPEN]).map_err(|_| {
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

fn wait_recorded(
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

pub(super) fn spawn_gated(
    command: &[OsString],
    cwd: &Path,
) -> Result<(Child, UnixStream), &'static str> {
    let (gate, receiver) = UnixStream::pair().map_err(|error| {
        report_start_error("command could not start: socket pair failed", error)
    })?;
    let program = env::current_exe().map_err(|error| {
        report_start_error(
            "command could not start: wrapper executable unavailable",
            error,
        )
    })?;

    let fd = receiver.as_raw_fd();
    let mut child = Command::new(program);
    child
        .arg(EXEC_GATED)
        .args(command)
        .current_dir(cwd)
        .process_group(0)
        .env_remove(BOARD_KEY_ENV);

    // SAFETY: the child only duplicates a live descriptor with async-signal-safe syscalls.
    unsafe {
        child.pre_exec(move || {
            if fd == GATE_FD {
                return inherit_fd(fd);
            }
            let result = libc::dup2(fd, GATE_FD);
            if result == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        })
    };

    let child = child
        .spawn()
        .map_err(|error| report_start_error("command could not start: spawn failed", error))?;
    Ok((child, gate))
}

fn inherit_fd(fd: i32) -> io::Result<()> {
    // SAFETY: fcntl takes an integer descriptor and does not need a pointer.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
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
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct TestState(std::path::PathBuf);

    impl TestState {
        fn new() -> Self {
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
        assert!(matches!(first, Err(result) if result.outcome == Outcome::NotStarted));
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

    #[test]
    fn owner_stop_after_observed_publish_exit_keeps_publish_result() {
        let state = TestState::new();
        let path = runfile::path(&state.0, "run").unwrap();
        let mut publish = Publisher {
            child: Command::new("/bin/sh")
                .args(["-c", "exit 0"])
                .spawn()
                .unwrap(),
            _lock: File::create(state.0.join("publish.lock")).unwrap(),
            stop_seen_at_exit: None,
        };
        let status = publish.child.wait().unwrap();
        let mut reported_stop_claim_error = false;
        publish
            .observe_exit(&path, &state.0, "run", &mut reported_stop_claim_error)
            .unwrap();

        let claims = state.0.join(runfile::STOP_CLAIMS_DIR);
        std::fs::create_dir(&claims).unwrap();
        std::fs::write(claims.join("run.json"), r#"{"at_unix_secs":1}"#).unwrap();
        let guard = LockedRun::acquire(path).unwrap();
        let mut result = Settlement::new(Outcome::Done, "finished");
        result.publish_result = Some(describe_exit(status));

        apply_stop_claim(
            &guard,
            &state.0,
            "run",
            publish.stop_during_publish(),
            &mut result,
            &mut reported_stop_claim_error,
        );
        let stored = result.to_json();
        assert_eq!(stored["outcome"], "stopped");
        assert_eq!(stored["publish_result"], "exit 0");
    }
}
