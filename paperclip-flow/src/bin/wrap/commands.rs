use super::Args;
use paperclip_flow::{
    group, lock,
    paperclip::{BOARD_KEY_ENV, adapter_env},
    runfile::{LockedRun, RunFile, Settlement, unix_secs},
};
use serde_json::{Value, json};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::File,
    io,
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
pub(super) const GATE_OPEN: u8 = b'1';
const GATE_FD: i32 = 3;
const CANNOT_EXECUTE: u8 = 127;
const STEP: Duration = Duration::from_millis(100);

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
        )?);
        result.publish_result = Some("publish exit not observed".into());
        let status = wait_recorded(path, record, running.child.id() as i32, deadline)
            .map_err(|cause| format!("publish: {cause}"))?
            .ok_or_else(|| format!("publish command hit the time limit of {} s", args.limit))?;
        let described = describe_exit(status);
        result.publish_result = Some(described.clone());
        if !status.success() {
            return Err(format!("publish command: {described}"));
        }
    }
    Ok(())
}

pub(super) struct Publisher {
    child: Child,
    _lock: File,
}

impl Publisher {
    fn spawn(
        script: &OsStr,
        run: &RunFile,
        state: &Path,
        path: &Path,
        deadline: Instant,
    ) -> Result<Self, &'static str> {
        let lock = loop {
            let end = deadline.min(Instant::now() + STEP);
            match lock::exclusive(&state.join("publish.lock"), end) {
                Ok(lock) => break lock,
                Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                    let guard = LockedRun::acquire(path.to_path_buf())
                        .map_err(|_| "run lock unavailable")?;
                    live_record(&guard, state, &run.run_id)?;
                    if Instant::now() >= deadline {
                        return Err("publish lock wait hit the time limit");
                    }
                }
                Err(_) => return Err("publish lock could not be acquired"),
            }
        };

        let guard = LockedRun::acquire(path.to_path_buf()).map_err(|_| "run lock unavailable")?;
        let mut record = live_record(&guard, state, &run.run_id)?;
        if Instant::now() >= deadline {
            return Err("publish command hit the time limit before starting");
        }
        record["publish_started_unix_secs"] = json!(unix_secs());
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
                record["publish_started_unix_secs"] = Value::Null;
                guard
                    .write_active(&record)
                    .map_err(|_| "publish start record could not be cleared")?;
                return Err("publish command could not start");
            }
        };
        Ok(Self { child, _lock: lock })
    }
}

fn live_record(guard: &LockedRun, state: &Path, run_id: &str) -> Result<Value, &'static str> {
    if guard
        .stop_claimed(state, run_id)
        .map_err(|_| "stop claim could not be read")?
    {
        return Err("stopped by you");
    }
    active_record(guard)
}

fn active_record(guard: &LockedRun) -> Result<Value, &'static str> {
    let error = "run file update failed";
    if guard.settled().map_err(|_| error)?.is_some() {
        return Err("run already settled");
    }
    guard
        .active()
        .map_err(|_| error)?
        .filter(|record| record["settled"].is_null())
        .ok_or("no active run record")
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
            let mut data = active_record(&guard)?;
            record.group_members = live;
            data["group_members"] = record.members_json();
            guard
                .write_active(&data)
                .map_err(|_| "run file update failed")?;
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
    eprintln!("flow-wrap: {reason} ({})", error.kind());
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
