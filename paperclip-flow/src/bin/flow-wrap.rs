use paperclip_flow::{
    cli::{COMMAND_START, PUBLISH, STATE_DIR, TIME_LIMIT_SECS, is_help},
    group, lock, needs,
    paperclip::{BOARD_KEY_ENV, Client, adapter_env, admission_deadline, issue, path_id},
    runfile::{self, Config, LockedRun, RunFile, RunInfo, Settlement, unix_secs},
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

const EXEC_GATED: &str = "--exec-gated";
const GATE_FD: i32 = 3;
const GATE_OPEN: u8 = b'1';
const CANNOT_EXECUTE: u8 = 127;
const STEP: Duration = Duration::from_millis(100);
const GROUP_NOT_STOPPED: &str = "wrapper could not stop the process group; processes may remain";

struct Args {
    state: PathBuf,
    limit: u64,
    publish: Option<OsString>,
    command: Vec<OsString>,
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| is_help(arg)) {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }

    if env::var_os(BOARD_KEY_ENV).is_some() {
        eprintln!("flow-wrap: unset {BOARD_KEY_ENV} before starting the wrapper");
        return ExitCode::from(2);
    }

    if args.peek().is_some_and(|arg| arg == EXEC_GATED) {
        args.next();
        return exec_gated(args.collect());
    }

    let Some(args) = parse(args) else {
        eprintln!("{}", usage());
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

fn usage() -> String {
    format!(
        "usage: flow-wrap {STATE_DIR} DIR {TIME_LIMIT_SECS} N [{PUBLISH} COMMAND] {COMMAND_START} CMD [ARGS...]"
    )
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Option<Args> {
    let (mut state, mut limit, mut publish) = (None, None, None);

    while let Some(arg) = args.next() {
        match arg.to_str()? {
            STATE_DIR if state.is_none() => state = Some(PathBuf::from(args.next()?)),
            TIME_LIMIT_SECS if limit.is_none() => {
                limit = Some(args.next()?.to_str()?.parse().ok()?)
            }
            PUBLISH if publish.is_none() => publish = Some(args.next()?),
            COMMAND_START => {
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
    fn connect(state: &Path) -> io::Result<Option<Self>> {
        let run_id = required(adapter_env::RUN_ID)?;
        path_id(&run_id)?;
        let mut info = RunInfo {
            run_id,
            issue_id: None,
            agent_id: required(adapter_env::AGENT_ID)
                .ok()
                .filter(|id| path_id(id).is_ok()),
            api_url: None,
            issue_key: None,
            issue_title: None,
            project_id: None,
            config: Config::read(state).ok(),
            start_unix_secs: unix_secs(),
        };
        let url = required(adapter_env::API_URL).ok();
        info.api_url = url.filter(|url| Client::new(url, None, None).is_ok());
        let api = info.api_url.as_deref().and_then(|url| {
            let key = required(adapter_env::API_KEY).ok()?;
            Client::new(url, Some(&key), Some(&info.run_id)).ok()
        });
        let Some(api) = api else {
            return refuse(
                state,
                &info,
                "api_failed",
                "Paperclip run connection is invalid",
            );
        };
        let deadline = admission_deadline();
        let Ok(issue_id) = api.issue_for_run_until(&info.run_id, deadline) else {
            return refuse(state, &info, "api_failed", "Paperclip run lookup failed");
        };
        info.issue_id = Some(issue_id.clone());
        let Ok(issue) = api.read_issue_until(&issue_id, deadline) else {
            return refuse(state, &info, "api_failed", "Paperclip issue lookup failed");
        };
        info.issue_key = issue["identifier"].as_str().map(str::to_owned);
        info.issue_title = issue["title"].as_str().map(str::to_owned);
        info.project_id = issue["projectId"].as_str().map(str::to_owned);

        let Some(config) = &info.config else {
            return refuse(
                state,
                &info,
                "no_project",
                "Flow configuration is missing or invalid",
            );
        };
        match info.project_id.as_deref() {
            None | Some("") => return refuse(state, &info, "no_project", "issue has no project"),
            Some(id) if id != config.project_id => {
                return refuse(
                    state,
                    &info,
                    "no_project",
                    "issue belongs to another project",
                );
            }
            Some(_) => {}
        }
        if runfile::is_stopped(state) {
            return refuse(state, &info, "not_started", "Flow is stopped");
        }
        let Some(agent_id) = info.agent_id else {
            return refuse(state, &info, "api_failed", "Paperclip agent ID is invalid");
        };

        Ok(Some(Self {
            api,
            api_url: info.api_url.unwrap(),
            issue_id,
            agent_id,
            run_id: info.run_id,
        }))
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
        if find_member(&group_members, pgid).is_none() {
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

    fn need(&self, state: &Path, kind: &str, cause: &str) {
        needs::append_or_report(
            "flow-wrap",
            state,
            &self.issue_id,
            &self.run_id,
            kind,
            cause,
        );
    }

    fn settle(&self, state: &Path, reason: Option<&str>, path: Option<&Path>) -> io::Result<bool> {
        let patched = match reason {
            Some(cause) => self.api.block(&self.issue_id, &self.agent_id, cause),
            None => self.api.set_status(&self.issue_id, issue::DONE),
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
            (false, false) => self.need(
                state,
                "api_failed",
                "Paperclip status and comment requests failed",
            ),
            (false, true) => self.need(state, "api_failed", "Paperclip status request failed"),
            (true, false) => self.need(state, "api_failed", "Paperclip comment request failed"),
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

fn refuse(state: &Path, info: &RunInfo, kind: &str, cause: &str) -> io::Result<Option<Run>> {
    fs::create_dir_all(runfile::dir(state))?;
    let locked = LockedRun::acquire(runfile::path(state, &info.run_id)?)?;
    if locked.settled()?.is_some() || locked.active()?.is_some() {
        return Ok(None);
    }
    let mut record = info.record(None);
    record["settled"] = Settlement::new("not_started", cause).to_json();
    locked.write_settled(&record)?;
    drop(locked);

    let mut entry = needs::Entry::new(
        info.issue_id.as_deref().unwrap_or_default(),
        &info.run_id,
        kind,
        cause,
        unix_secs(),
    );
    entry.issue_key.clone_from(&info.issue_key);
    entry.command_result = Some("not started".into());
    if let Err(error) = needs::upsert(state, entry) {
        eprintln!(
            "flow-wrap: could not write needs-you entry ({})",
            error.kind()
        );
    }
    eprintln!("flow-wrap: {cause}");
    Ok(None)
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
    let Some(run) = Run::connect(&args.state)? else {
        return Ok(false);
    };
    fs::create_dir_all(&args.state)?;
    let timing = Timing::new(args.limit)?;
    let cwd = env::current_dir()?;

    let (child, gate) = match spawn_gated(&args.command, &cwd) {
        Ok(spawned) => spawned,
        Err(reason) => return run.settle(&args.state, Some(reason), None),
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
                run.need(&args.state, "processes_may_remain", GROUP_NOT_STOPPED);
            }
            return run.settle(&args.state, Some(reason), None);
        }
    };

    let mut publisher = None;
    let reason = run_commands(args, gate, &mut record, timing.deadline, &mut publisher).err();

    let stopped = stop_and_reap(child, publisher).is_ok();
    if !stopped {
        run.need(&args.state, "processes_may_remain", GROUP_NOT_STOPPED);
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
    let started = gate.write_all(&[GATE_OPEN]);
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
            .env_remove(adapter_env::API_KEY);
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

fn find_member(members: &[group::Member], pid: i32) -> Option<group::Member> {
    members.iter().copied().find(|member| member.pid == pid)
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
        if let Some(leader) = find_member(&record.group_members, record.pgid)
            && find_member(&live, record.pgid).is_none()
        {
            live.push(leader);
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

fn report_start_error(reason: &'static str, error: io::Error) -> &'static str {
    eprintln!("flow-wrap: {reason} ({})", error.kind());
    reason
}

fn spawn_gated(command: &[OsString], cwd: &Path) -> Result<(Child, UnixStream), &'static str> {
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

fn exec_gated(command: Vec<OsString>) -> ExitCode {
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
