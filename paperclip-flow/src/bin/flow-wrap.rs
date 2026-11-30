use paperclip_flow::{
    group, lock, needs,
    paperclip::{Client, path_id},
    runfile::{RunFile, unix_secs},
};
use std::{
    env,
    ffi::OsString,
    fs::{self, File},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::{
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::PathBuf,
    process::{Child, Command, ExitCode, ExitStatus},
    time::{Duration, Instant},
};

const GATE_FD: i32 = 3;
const STEP: Duration = Duration::from_millis(100);

struct Args {
    state: PathBuf,
    limit: u64,
    publish: Option<OsString>,
    command: Vec<OsString>,
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "--exec-gated") {
        args.next();
        return exec_gated(args.collect());
    }
    let Some(args) = parse(args) else {
        eprintln!(
            "usage: flow-wrap --state-dir DIR --time-limit-secs N [--publish COMMAND] -- CMD [ARGS...]"
        );
        return ExitCode::from(2);
    };
    match run(args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("flow-wrap: {error}");
            ExitCode::FAILURE
        }
    }
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Args> {
    let (mut state, mut limit, mut publish) = (None, None, None);
    while let Some(arg) = args.next() {
        match arg.to_str()? {
            "--state-dir" if state.is_none() => state = Some(PathBuf::from(args.next()?)),
            "--time-limit-secs" if limit.is_none() => {
                limit = Some(args.next()?.to_str()?.parse().ok()?)
            }
            "--publish" if publish.is_none() => publish = Some(args.next()?),
            "--" => {
                let command: Vec<_> = args.collect();
                if command.is_empty() {
                    return None;
                }
                return Some(Args {
                    state: state?,
                    limit: limit?,
                    publish,
                    command,
                });
            }
            _ => return None,
        }
    }
    None
}

fn required(name: &'static str) -> io::Result<String> {
    env::var(name)
        .ok()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| io::Error::other(format!("{name} is missing or invalid")))
}

fn run(args: Args) -> io::Result<bool> {
    let api_url = required("PAPERCLIP_API_URL")?;
    let key = required("PAPERCLIP_API_KEY")?;
    let run_id = required("PAPERCLIP_RUN_ID")?;
    let agent_id = required("PAPERCLIP_AGENT_ID")?;
    path_id(&run_id)?;
    path_id(&agent_id)?;
    let api = Client::new(&api_url, Some(&key), Some(&run_id))?;
    let issue_id = match env::var("PAPERCLIP_TASK_ID") {
        Ok(value) => path_id(&value)?.to_owned(),
        Err(env::VarError::NotPresent) => match api.issue_for_run(&run_id) {
            Ok(value) => value,
            Err(_) => {
                needs::append(
                    &args.state,
                    "",
                    &run_id,
                    "Paperclip run lookup failed; the issue ID is unknown",
                )?;
                return Err(io::Error::other("Paperclip run lookup failed"));
            }
        },
        Err(env::VarError::NotUnicode(_)) => {
            return Err(io::Error::other("PAPERCLIP_TASK_ID is invalid"));
        }
    };
    fs::create_dir_all(&args.state)?;
    let start_unix_secs = unix_secs();
    let deadline_unix_secs = start_unix_secs
        .checked_add(args.limit)
        .ok_or_else(|| io::Error::other("time limit is too large"))?;
    let deadline = Instant::now()
        .checked_add(Duration::from_secs(args.limit))
        .ok_or_else(|| io::Error::other("time limit is too large"))?;
    let wrapper_pid = std::process::id() as i32;
    let wrapper_start_marker = group::identity(wrapper_pid)?.map(|member| member.start_marker);
    let (mut child, mut gate) = match spawn_gated(&args.command) {
        Ok(spawned) => spawned,
        Err(_) => {
            return settle(
                &api,
                &args,
                &issue_id,
                &agent_id,
                &run_id,
                Some("command could not start"),
                None,
            );
        }
    };
    let pgid = child.id() as i32;
    let pending = (|| {
        let leader_start_unix_secs = group::process_start(pgid)?
            .ok_or_else(|| io::Error::other("command leader identity unavailable"))?;
        let group_members = group::members(pgid)?;
        if !group_members.iter().any(|member| member.pid == pgid) {
            return Err(io::Error::other("command leader is not in its group"));
        }
        let record = RunFile {
            run_id,
            issue_id,
            agent_id,
            api_url,
            wrapper_pid,
            pgid,
            leader_start_unix_secs,
            start_unix_secs,
            deadline_unix_secs,
            wrapper_start_marker,
            group_members,
        };
        let path = record.write(&args.state)?;
        Ok((record, path))
    })();
    let (mut record, path) = match pending {
        Ok(record) => record,
        Err(error) => {
            drop(gate);
            let _ = child.wait();
            return Err(error);
        }
    };
    let started = gate.write_all(b"1");
    drop(gate);
    let mut publish_lock: Option<File> = None;
    let mut publisher = None;
    let outcome = (|| -> io::Result<Option<String>> {
        started?;
        match wait_recorded(&mut record, child.id() as i32, &args, deadline)? {
            Some(status) if status.success() => {}
            Some(status) => return Ok(Some(exit_reason("command", status))),
            None => return Ok(Some("command hit the time limit".into())),
        }
        if let Some(script) = &args.publish {
            let lock = match lock::exclusive(&args.state.join("publish.lock"), Some(deadline)) {
                Ok(file) => file,
                Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                    return Ok(Some("publish lock wait hit the time limit".into()));
                }
                Err(error) => return Err(error),
            };
            let lock_fd = lock.as_raw_fd();
            publish_lock = Some(lock);
            let mut shell = Command::new("/bin/sh");
            shell
                .arg("-c")
                .arg(script)
                .process_group(pgid)
                .env_remove("PAPERCLIP_API_KEY")
                .env_remove("FLOW_BOARD_KEY");
            // SAFETY: the child only runs fcntl on the lock descriptor held through spawn.
            unsafe {
                shell.pre_exec(move || inherit_fd(lock_fd));
            }
            let child = shell.spawn()?;
            let pid = child.id() as i32;
            publisher = Some(child);
            match wait_recorded(&mut record, pid, &args, deadline)? {
                Some(status) if status.success() => {}
                Some(status) => return Ok(Some(exit_reason("publish command", status))),
                None => return Ok(Some("publish command hit the time limit".into())),
            }
        }
        Ok(None)
    })();
    let reason = outcome.unwrap_or_else(|_| Some("command or publish step could not run".into()));
    let cleanup = if reason.is_some() {
        group::stop(pgid, record.leader_start_unix_secs)
    } else {
        Ok(())
    };
    if cleanup.is_ok() {
        if let Some(mut publisher) = publisher {
            publisher.wait()?;
        }
        child.wait()?;
    }
    drop(publish_lock);
    let settled = settle(
        &api,
        &args,
        &record.issue_id,
        &record.agent_id,
        &record.run_id,
        reason.as_deref(),
        cleanup.as_ref().ok().map(|_| &path),
    )?;
    if cleanup.is_err() {
        needs::append(
            &args.state,
            &record.issue_id,
            &record.run_id,
            "wrapper could not stop the process group; processes may remain",
        )?;
    }
    Ok(settled && cleanup.is_ok())
}

fn settle(
    api: &Client,
    args: &Args,
    issue_id: &str,
    agent_id: &str,
    run_id: &str,
    reason: Option<&str>,
    path: Option<&PathBuf>,
) -> io::Result<bool> {
    let patched = match reason {
        Some(cause) => api.block(issue_id, agent_id, cause),
        None => api.set_status(issue_id, "done"),
    }
    .is_ok();
    let commented = api
        .comment(
            issue_id,
            reason.unwrap_or("command and publish step completed"),
        )
        .is_ok();
    match (patched, commented) {
        (false, false) => needs::append(
            &args.state,
            issue_id,
            run_id,
            "Paperclip status and comment requests failed",
        )?,
        (false, true) => needs::append(
            &args.state,
            issue_id,
            run_id,
            "Paperclip status request failed",
        )?,
        (true, false) => needs::append(
            &args.state,
            issue_id,
            run_id,
            "Paperclip comment request failed",
        )?,
        (true, true) => {}
    }
    if let Some(path) = path {
        match fs::remove_file(path) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(patched && commented && reason.is_none())
}

fn exit_reason(name: &str, status: ExitStatus) -> String {
    if let Some(code) = status.code() {
        format!("{name} exited with code {code}")
    } else if let Some(signal) = status.signal() {
        format!("{name} stopped with signal {signal}")
    } else {
        format!("{name} did not complete")
    }
}

fn wait_recorded(
    record: &mut RunFile,
    pid: i32,
    args: &Args,
    deadline: Instant,
) -> io::Result<Option<ExitStatus>> {
    loop {
        let mut live = group::members(record.pgid)?;
        // Keep the original leader identity even while it is an unreaped zombie.
        if let Some(leader) = record
            .group_members
            .iter()
            .find(|member| member.pid == record.pgid)
            && !live.iter().any(|member| member.pid == record.pgid)
        {
            live.push(*leader);
            live.sort_unstable_by_key(|member| member.pid);
        }
        if live != record.group_members {
            record.group_members = live;
            record.write(&args.state)?;
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        if let Some(status) = group::wait(pid, deadline.min(Instant::now() + STEP))? {
            return Ok(Some(status));
        }
    }
}

fn spawn_gated(command: &[OsString]) -> io::Result<(Child, UnixStream)> {
    let (gate, receiver) = UnixStream::pair()?;
    let fd = receiver.as_raw_fd();
    let mut child = Command::new(env::current_exe()?);
    child.arg("--exec-gated").args(command).process_group(0);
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
    Ok((child.spawn()?, gate))
}

fn inherit_fd(fd: i32) -> io::Result<()> {
    // SAFETY: fcntl takes an integer descriptor and does not need a pointer.
    if unsafe { libc::fcntl(fd, libc::F_SETFD, 0) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn exec_gated(command: Vec<OsString>) -> ExitCode {
    if command.is_empty() {
        return ExitCode::from(127);
    }
    let mut ready = 0_u8;
    // SAFETY: read accepts an invalid descriptor and the buffer holds one writable byte.
    let count = unsafe { libc::read(GATE_FD, (&mut ready as *mut u8).cast(), 1) };
    if count != 1 || ready != b'1' {
        return ExitCode::from(127);
    }
    // SAFETY: this internal child owns the startup descriptor and no longer needs it.
    unsafe {
        libc::close(GATE_FD);
    }
    let _ = Command::new(&command[0]).args(&command[1..]).exec();
    ExitCode::from(127)
}
