#[path = "wrap/commands.rs"]
mod commands;

use commands::{
    EXEC_GATED, GATE_OPEN, describe_exit, exec_gated, find_member, run_commands, spawn_gated,
    stop_and_reap,
};
use paperclip_flow::{
    cli::{COMMAND_START, PUBLISH, STATE_DIR, TIME_LIMIT_SECS, is_help},
    group, needs,
    paperclip::{BOARD_KEY_ENV, Client, adapter_env, admission_deadline, issue, path_id},
    runfile::{self, Config, LockedRun, RunFile, RunInfo, Settlement, unix_secs},
};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::{Child, ExitCode},
    thread,
    time::{Duration, Instant},
};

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
    issue_id: String,
    agent_id: String,
    info: RunInfo,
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
        let Some(agent_id) = info.agent_id.clone() else {
            return refuse(state, &info, "api_failed", "Paperclip agent ID is invalid");
        };

        Ok(Some(Self {
            api,
            issue_id,
            agent_id,
            info,
        }))
    }

    fn identity(&self, pgid: i32, timing: &Timing) -> Result<RunFile, &'static str> {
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

        Ok(RunFile {
            run_id: self.info.run_id.clone(),
            issue_id: self.issue_id.clone(),
            agent_id: self.agent_id.clone(),
            api_url: self.info.api_url.clone().unwrap(),
            wrapper_pid,
            pgid,
            leader_start_unix_secs,
            start_unix_secs: self.info.start_unix_secs,
            deadline_unix_secs: timing.deadline_unix_secs,
            wrapper_start_marker,
            group_members,
        })
    }

    fn write_paperclip(&self, state: &Path, result: &Settlement) -> Option<&'static str> {
        let status = if result.outcome == "done" {
            issue::DONE
        } else {
            issue::BLOCKED
        };
        let patched = if status == issue::DONE {
            self.api.set_status(&self.issue_id, status)
        } else {
            self.api
                .block(&self.issue_id, &self.agent_id, &result.cause)
        }
        .is_ok();
        let commented = self.api.comment(&self.issue_id, &result.cause).is_ok();
        let failure = match (patched, commented) {
            (false, false) => "Paperclip status and comment requests failed",
            (false, true) => "Paperclip status request failed",
            (true, false) => "Paperclip comment request failed",
            (true, true) => return Some(status),
        };
        write_need(state, &self.info, "api_failed", failure, result);
        None
    }

    fn finish(
        &self,
        state: &Path,
        path: &Path,
        guard: LockedRun,
        mut record: Value,
        result: Settlement,
        cleaned: bool,
    ) -> io::Result<bool> {
        record["settled"] = result.to_json();
        let stored = if cleaned {
            guard.move_to_settled(&record)
        } else {
            guard.write_active(&record)
        };
        drop(guard);
        stored?;

        let status = self.write_paperclip(state, &result);
        if !cleaned {
            write_need(
                state,
                &self.info,
                "processes_may_remain",
                GROUP_NOT_STOPPED,
                &result,
            );
        }
        let kind = match result.outcome {
            "blocked" => Some("failed"),
            "stopped" => Some("stopped"),
            "not_started" => Some("not_started"),
            _ => None,
        };
        if let Some(kind) = kind {
            write_need(state, &self.info, kind, &result.cause, &result);
        }
        if let Some(status) = status {
            let guard = LockedRun::acquire(path.to_path_buf())?;
            if let Some(mut settled) = guard.settled()? {
                settled["settled"]["paperclip_status"] = json!(status);
                guard.write_settled(&settled)?;
            } else if let Some(mut active) = guard.active()? {
                active["settled"]["paperclip_status"] = json!(status);
                guard.write_active(&active)?;
            }
        }
        Ok(cleaned && status.is_some() && result.outcome == "done")
    }
}

fn write_need(state: &Path, info: &RunInfo, kind: &str, cause: &str, result: &Settlement) {
    let mut entry = needs::Entry::new(
        info.issue_id.as_deref().unwrap_or_default(),
        &info.run_id,
        kind,
        cause,
        unix_secs(),
    );
    entry.issue_key.clone_from(&info.issue_key);
    entry.command_result = Some(result.command_result.clone());
    entry.exit_code = result.exit_code.map(i64::from);
    if let Err(error) = needs::upsert(state, entry) {
        eprintln!(
            "flow-wrap: could not write needs-you entry ({})",
            error.kind()
        );
    }
}

fn refuse(state: &Path, info: &RunInfo, kind: &str, cause: &str) -> io::Result<Option<Run>> {
    fs::create_dir_all(runfile::dir(state))?;
    let locked = LockedRun::acquire(runfile::path(state, &info.run_id)?)?;
    if locked.settled()?.is_some() || locked.active()?.is_some() {
        return Ok(None);
    }
    let mut record = info.record(None);
    let result = Settlement::new("not_started", cause);
    record["settled"] = result.to_json();
    locked.write_settled(&record)?;
    drop(locked);
    write_need(state, info, kind, cause, &result);
    eprintln!("flow-wrap: {cause}");
    Ok(None)
}

struct Timing {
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
            deadline_unix_secs,
            deadline,
        })
    }
}

fn run(args: Args) -> io::Result<bool> {
    let Some(run) = Run::connect(&args.state)? else {
        return Ok(false);
    };
    let state = &args.state;
    let path = runfile::path(state, &run.info.run_id)?;
    let timing = Timing::new(args.limit)?;
    let cwd = env::current_dir();

    if let Err(error) = fs::create_dir_all(runfile::dir(state)) {
        // No process can be tracked here. Keep the stage-0 blocked report for a trusted issue.
        let result = Settlement::new(
            "blocked",
            "command could not start: run folder is unavailable",
        );
        run.write_paperclip(state, &result);
        write_need(state, &run.info, "failed", &result.cause, &result);
        return Err(error);
    }

    let guard = LockedRun::acquire(path.clone())?;
    if guard.settled()?.is_some() || guard.active()?.is_some() {
        return Err(io::Error::other("a record for this run already exists"));
    }

    let failed_start = |guard, cause| {
        run.finish(
            state,
            &path,
            guard,
            run.info.record(None),
            Settlement::new("blocked", cause),
            true,
        )
    };
    if runfile::is_stopped(state) {
        let result = Settlement::new("not_started", "Not started: flow is stopped");
        return run.finish(state, &path, guard, run.info.record(None), result, true);
    }
    let cwd = match cwd {
        Ok(cwd) if cwd.to_str().is_some() => cwd,
        _ => {
            return failed_start(
                guard,
                "command could not start: working folder is unavailable",
            );
        }
    };

    let (child, mut gate) = match spawn_gated(&args.command, &cwd) {
        Ok(spawned) => spawned,
        Err(cause) => return failed_start(guard, cause),
    };
    let identity = match run.identity(child.id() as i32, &timing) {
        Ok(identity) => identity,
        Err(cause) => {
            drop(gate);
            let cleaned = stop_and_reap(child, None).is_ok();
            let finished = failed_start(guard, cause);
            if !cleaned {
                let result = Settlement::new("blocked", cause);
                write_need(
                    state,
                    &run.info,
                    "processes_may_remain",
                    GROUP_NOT_STOPPED,
                    &result,
                );
            }
            return finished;
        }
    };
    let mut record = run.info.record(Some(&identity));
    let launch = if guard.write_active(&record).is_err() {
        Err(Settlement::new(
            "blocked",
            "command could not start: run file write failed",
        ))
    } else if runfile::is_stopped(state) {
        Err(Settlement::new(
            "not_started",
            "Not started: flow is stopped",
        ))
    } else if gate.write_all(&[GATE_OPEN]).is_err() {
        Err(Settlement::new(
            "blocked",
            "command could not start: startup gate failed",
        ))
    } else {
        record["workspace"] = json!(cwd);
        record["cmd_started_unix_secs"] = json!(unix_secs());
        guard
            .write_active(&record)
            .map_err(|_| Settlement::new("blocked", "command start could not be recorded"))
    };
    drop(gate);
    if let Err(mut result) = launch {
        let reaped = stop_and_reap(child, None);
        if reaped.is_ok() && record["cmd_started_unix_secs"].is_null() {
            record = run.info.record(None);
        }
        if !record["cmd_started_unix_secs"].is_null() {
            result.command_result = "command exit not observed".into();
            if let Ok((status, _)) = &reaped {
                result.command_result = describe_exit(*status);
                result.exit_code = status.code();
            }
        }
        return run.finish(state, &path, guard, record, result, reaped.is_ok());
    }
    drop(guard);

    thread::scope(|scope| {
        let link = thread::Builder::new().spawn_scoped(scope, || {
            if let Err(error) = needs::link_newer(state, &run.issue_id, &run.info.run_id) {
                eprintln!(
                    "flow-wrap: could not link needs-you entries ({})",
                    error.kind()
                );
            }
        });
        if let Err(error) = link {
            eprintln!(
                "flow-wrap: could not start needs-you link update ({})",
                error.kind()
            );
        }
        supervise(&run, &args, path, identity, timing.deadline, child)
    })
}

fn supervise(
    run: &Run,
    args: &Args,
    path: PathBuf,
    mut identity: RunFile,
    deadline: Instant,
    child: Child,
) -> io::Result<bool> {
    let state = &args.state;
    let mut result = Settlement::new("done", "command and publish step completed");
    let mut publisher = None;
    if let Err(cause) = run_commands(
        args,
        &path,
        &mut identity,
        deadline,
        &mut publisher,
        &mut result,
    ) {
        result.outcome = "blocked";
        result.cause = cause;
    }

    let guard = LockedRun::acquire(path.clone());
    let reaped = stop_and_reap(child, publisher);
    let guard = guard?;
    if guard.settled()?.is_some() {
        return Ok(false);
    }
    let Some(record) = guard.active()?.filter(|record| record["settled"].is_null()) else {
        return Ok(false);
    };

    if let Ok((command, publish)) = &reaped {
        result.command_result = describe_exit(*command);
        result.exit_code = command.code();
        if let Some(status) = publish {
            result.publish_result = Some(describe_exit(*status));
        }
    }
    match guard.stop_claimed(state, &run.info.run_id) {
        Ok(true) => result.apply_owner_stop(),
        Ok(false) => {}
        Err(error) => {
            eprintln!(
                "flow-wrap: could not read owner stop claim ({})",
                error.kind()
            );
        }
    }
    run.finish(state, &path, guard, record, result, reaped.is_ok())
}
