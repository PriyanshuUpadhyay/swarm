use paperclip_flow::{
    group, lock, needs,
    paperclip::{Client, path_id},
    runfile::{RunFile, unix_secs},
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Write},
    os::{
        fd::AsRawFd,
        unix::{
            net::UnixStream,
            process::{CommandExt, ExitStatusExt},
        },
    },
    path::{Path, PathBuf},
    process::{Child, Command, ExitCode, ExitStatus},
    time::{Duration, Instant},
};

const GATE_FD: i32 = 3;
const STEP: Duration = Duration::from_millis(100);
const USAGE: &str =
    "usage: flow-wrap --state-dir DIR --time-limit-secs N [--publish COMMAND] -- CMD [ARGS...]";
const GROUP_NOT_STOPPED: &str = "wrapper could not stop the process group; processes may remain";

struct Args {
    state: PathBuf,
    limit: u64,
    publish: Option<OsString>,
    command: Vec<OsString>,
}

fn main() -> ExitCode {
    if env::var_os("FLOW_BOARD_KEY").is_some() {
        eprintln!("flow-wrap: unset FLOW_BOARD_KEY before starting the wrapper");
        return ExitCode::from(2);
    }

    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| arg == "--exec-gated") {
        args.next();
        return exec_gated(args.collect());
    }

    if args
        .peek()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }

    let Some(args) = parse(args) else {
        eprintln!("{USAGE}");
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

struct Run {
    api: Client,
    api_url: String,
    issue_id: String,
    agent_id: String,
    run_id: String,
}

impl Run {
    fn connect(state: &Path) -> io::Result<Self> {
        let api_url = required("PAPERCLIP_API_URL")?;
        let key = required("PAPERCLIP_API_KEY")?;
        let run_id = required("PAPERCLIP_RUN_ID")?;
        let agent_id = required("PAPERCLIP_AGENT_ID")?;
        path_id(&run_id)?;
        path_id(&agent_id)?;
        let api = Client::new(&api_url, Some(&key), Some(&run_id))?;

        let issue_id = match env::var("PAPERCLIP_TASK_ID") {
            Ok(value) => path_id(&value)?.to_owned(),
            Err(env::VarError::NotPresent) => api.issue_for_run(&run_id).map_err(|_| {
                needs::append_or_report(
                    "flow-wrap",
                    state,
                    "",
                    &run_id,
                    "Paperclip run lookup failed; the issue ID is unknown",
                );
                io::Error::other("Paperclip run lookup failed")
            })?,

            Err(env::VarError::NotUnicode(_)) => {
                return Err(io::Error::other("PAPERCLIP_TASK_ID is invalid"));
            }
        };

        Ok(Self {
            api,
            api_url,
            issue_id,
            agent_id,
            run_id,
        })
    }

    fn record(
        &self,
        state: &Path,
        pgid: i32,
        timing: &Timing,
    ) -> Result<(RunFile, PathBuf), &'static str> {
        let wrapper_pid = std::process::id() as i32;
        let wrapper_start_marker = group::identity(wrapper_pid)
            .map_err(|_| "command could not start: wrapper identity unavailable")?
            .map(|member| member.start_marker);
        let leader_start_unix_secs = group::process_start(pgid)
            .ok()
            .flatten()
            .ok_or("command could not start: leader identity unavailable")?;

        let group_members = group::members(pgid)
            .map_err(|_| "command could not start: group listing failed")?
            .known;
        if !group_members.iter().any(|member| member.pid == pgid) {
            return Err("command could not start: leader is not in its group");
        }

        let record = RunFile {
            run_id: self.run_id.clone(),
            issue_id: self.issue_id.clone(),
            agent_id: self.agent_id.clone(),
            api_url: self.api_url.clone(),
            wrapper_pid,
            pgid,
            leader_start_unix_secs,
            start_unix_secs: timing.start_unix_secs,
            deadline_unix_secs: timing.deadline_unix_secs,
            wrapper_start_marker,
            group_members,
        };

        let path = record
            .write(state)
            .map_err(|_| "command could not start: run file write failed")?;
        Ok((record, path))
    }

    fn need(&self, state: &Path, reason: &str) {
        needs::append_or_report("flow-wrap", state, &self.issue_id, &self.run_id, reason);
    }

    fn settle(&self, state: &Path, reason: Option<&str>, path: Option<&Path>) -> io::Result<bool> {
        let patched = match reason {
            Some(cause) => self.api.block(&self.issue_id, &self.agent_id, cause),
            None => self.api.set_status(&self.issue_id, "done"),
        }
        .is_ok();
        let commented = self
            .api
            .comment(
                &self.issue_id,
                reason.unwrap_or("command and publish step completed"),
            )
            .is_ok();

        match (patched, commented) {
            (false, false) => self.need(state, "Paperclip status and comment requests failed"),
            (false, true) => self.need(state, "Paperclip status request failed"),
            (true, false) => self.need(state, "Paperclip comment request failed"),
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
}

struct Timing {
    start_unix_secs: u64,
    deadline_unix_secs: u64,
    deadline: Instant,
}

impl Timing {
    fn new(limit: u64) -> io::Result<Self> {
        let too_large = || io::Error::other("time limit is too large");
        let start_unix_secs = unix_secs();
        let deadline_unix_secs = start_unix_secs.checked_add(limit).ok_or_else(too_large)?;
        let deadline = Instant::now()
            .checked_add(Duration::from_secs(limit))
            .ok_or_else(too_large)?;
        Ok(Self {
            start_unix_secs,
            deadline_unix_secs,
            deadline,
        })
    }
}

fn run(args: Args) -> io::Result<bool> {
    let run = Run::connect(&args.state)?;
    fs::create_dir_all(&args.state)?;
    let timing = Timing::new(args.limit)?;

    let (child, gate) = match spawn_gated(&args.command) {
        Ok(spawned) => spawned,
        Err(_) => return run.settle(&args.state, Some("command could not start"), None),
    };

    run_gated_command(&run, &args, &timing, child, gate)
}

fn run_gated_command(
    run: &Run,
    args: &Args,
    timing: &Timing,
    child: Child,
    gate: UnixStream,
) -> io::Result<bool> {
    let (mut record, path) = match run.record(&args.state, child.id() as i32, timing) {
        Ok(record) => record,
        Err(reason) => {
            drop(gate);

            if stop_and_reap(child, None).is_err() {
                run.need(&args.state, GROUP_NOT_STOPPED);
            }
            return run.settle(&args.state, Some(reason), None);
        }
    };

    let mut publisher = None;
    let reason = run_commands(args, gate, &mut record, timing.deadline, &mut publisher).err();

    let stopped = stop_and_reap(child, publisher).is_ok();
    if !stopped {
        run.need(&args.state, GROUP_NOT_STOPPED);
    }
    let settled = run.settle(
        &args.state,
        reason.as_deref(),
        stopped.then_some(path.as_path()),
    )?;
    Ok(settled && stopped)
}

fn stop_and_reap(mut child: Child, publisher: Option<Publisher>) -> io::Result<()> {
    group::stop(&child)?;
    if let Some(mut publisher) = publisher {
        publisher.child.wait()?;
    }
    child.wait()?;
    Ok(())
}

fn run_commands(
    args: &Args,
    mut gate: UnixStream,
    record: &mut RunFile,
    deadline: Instant,
    publisher: &mut Option<Publisher>,
) -> Result<(), String> {
    let started = gate.write_all(b"1");
    drop(gate);
    started.map_err(|_| "command could not start: startup gate failed")?;
    wait_for_command(record, record.pgid, &args.state, deadline, "command")?;

    if let Some(script) = &args.publish {
        let running = publisher.insert(Publisher::spawn(
            script,
            record.pgid,
            &args.state,
            deadline,
        )?);

        wait_for_command(
            record,
            running.child.id() as i32,
            &args.state,
            deadline,
            "publish command",
        )?;
    }
    Ok(())
}

struct Publisher {
    child: Child,
    _lock: File,
}

impl Publisher {
    fn spawn(
        script: &OsStr,
        pgid: i32,
        state: &Path,
        deadline: Instant,
    ) -> Result<Self, &'static str> {
        let lock = lock::exclusive(&state.join("publish.lock"), deadline).map_err(|error| {
            if error.kind() == io::ErrorKind::TimedOut {
                "publish lock wait hit the time limit"
            } else {
                "publish lock could not be acquired"
            }
        })?;
        let lock_fd = lock.as_raw_fd();

        let mut shell = Command::new("/bin/sh");
        shell
            .arg("-c")
            .arg(script)
            .process_group(pgid)
            .env_remove("PAPERCLIP_API_KEY");
        // SAFETY: the child only runs fcntl on the lock descriptor held through spawn.
        unsafe {
            shell.pre_exec(move || inherit_fd(lock_fd));
        }

        let child = shell
            .spawn()
            .map_err(|_| "publish command could not start")?;
        Ok(Self { child, _lock: lock })
    }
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

fn wait_for_command(
    record: &mut RunFile,
    pid: i32,
    state: &Path,
    deadline: Instant,
    name: &str,
) -> Result<(), String> {
    match wait_recorded(record, pid, state, deadline).map_err(|cause| format!("{name}: {cause}"))? {
        Some(status) if status.success() => Ok(()),
        Some(status) => Err(exit_reason(name, status)),
        None => Err(format!("{name} hit the time limit")),
    }
}

fn wait_recorded(
    record: &mut RunFile,
    pid: i32,
    state: &Path,
    deadline: Instant,
) -> Result<Option<ExitStatus>, &'static str> {
    loop {
        let mut live = group::members(record.pgid)
            .map_err(|_| "group listing failed")?
            .known;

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
            record.write(state).map_err(|_| "run file update failed")?;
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

fn spawn_gated(command: &[OsString]) -> io::Result<(Child, UnixStream)> {
    let (gate, receiver) = UnixStream::pair()?;
    let fd = receiver.as_raw_fd();
    let mut child = Command::new(env::current_exe()?);
    child
        .arg("--exec-gated")
        .args(command)
        .process_group(0)
        .env_remove("FLOW_BOARD_KEY");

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
    let Some((program, args)) = command.split_first() else {
        eprintln!("flow-wrap: gated command is missing");
        return ExitCode::from(127);
    };

    let mut ready = 0_u8;
    // SAFETY: read accepts an invalid descriptor and the buffer holds one writable byte.
    let count = unsafe { libc::read(GATE_FD, (&mut ready as *mut u8).cast(), 1) };
    if count != 1 || ready != b'1' {
        eprintln!("flow-wrap: command startup gate failed");
        return ExitCode::from(127);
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
    ExitCode::from(127)
}
