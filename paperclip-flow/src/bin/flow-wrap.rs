#[path = "wrap/commands.rs"]
mod commands;
#[path = "wrap/tree.rs"]
mod tree;

use commands::{
    EXEC_GATED, active_record, apply_stop_claim, describe_exit, exec_gated, find_member, open_gate,
    run_commands, spawn_gated, spawn_unless_stopped, stop_and_reap,
};
use paperclip_flow::{
    cli::{COMMAND_START, PUBLISH, STATE_DIR, TIME_LIMIT_SECS, is_help},
    group, needs,
    paperclip::{BOARD_KEY_ENV, Client, adapter_env, admission_deadline, issue, path_id},
    runfile::{self, Config, LockedRun, Outcome, RunFile, RunInfo, Settlement, field, unix_secs},
};
use serde_json::{Value, json};
use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::{Child, ExitCode},
    thread,
    time::{Duration, Instant},
};

const GROUP_NOT_STOPPED: &str = "wrapper could not stop the process group; processes may remain";
const PROGRAM: &str = "flow-wrap";
const RUN_ALREADY_RECORDED: &str = "a record for this run already exists";
const STORE_FAILED: &str = "run file write failed";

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
    admission_deadline: Instant,
    tree_task_limit: u64,
}

impl Run {
    fn connect(state: &Path) -> io::Result<Option<Self>> {
        let run_id = required(adapter_env::RUN_ID)?;
        path_id(&run_id)?;

        let (config, config_error) = match Config::read(state) {
            Ok(config) => (Some(config), None),
            Err(error) => (None, Some(format!("config.json: {error}"))),
        };

        let mut info = RunInfo {
            run_id,
            issue_id: None,
            agent_id: required(adapter_env::AGENT_ID)
                .ok()
                .filter(|id| path_id(id).is_ok()),
            api_url: None,
            issue_key: None,
            issue_title: None,
            parent_issue_id: None,
            project_id: None,
            config,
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
        let parent = tree::parent_id(&issue);
        info.parent_issue_id = parent.ok().flatten().map(str::to_owned);
        info.project_id = issue["projectId"].as_str().map(str::to_owned);

        let Some(config) = &info.config else {
            let cause = config_error
                .as_deref()
                .unwrap_or("config.json: invalid Flow configuration");
            return refuse(state, &info, "no_project", cause);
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

        if parent.is_err() {
            return refuse(
                state,
                &info,
                "api_failed",
                "Paperclip issue has an invalid parentId",
            );
        }

        let Some(agent_id) = info.agent_id.clone() else {
            return refuse(state, &info, "api_failed", "Paperclip agent ID is invalid");
        };

        Ok(Some(Self {
            api,
            issue_id,
            agent_id,
            tree_task_limit: config.tree_task_limit,
            info,
            admission_deadline: deadline,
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
        let (status, patch) = if result.outcome == Outcome::Done {
            (
                issue::DONE,
                self.api.set_status(&self.issue_id, issue::DONE),
            )
        } else {
            (
                issue::BLOCKED,
                self.api
                    .block(&self.issue_id, &self.agent_id, &result.cause),
            )
        };

        let patched = patch.is_ok();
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

    fn report_store_failure(&self, state: &Path, result: Settlement) {
        self.write_paperclip(state, &result);
        write_need(state, &self.info, "failed", &result.cause, &result);
    }

    fn finish(
        &self,
        state: &Path,
        guard: LockedRun,
        mut record: Value,
        result: Settlement,
        cleaned: bool,
        entry_kind: Option<&str>,
    ) -> io::Result<bool> {
        record[field::SETTLED] = result.to_json();
        let stored = if cleaned {
            guard.move_to_settled(&record)
        } else {
            guard.write_active(&record)
        };
        drop(guard);

        let status = if stored.is_ok() {
            self.write_paperclip(state, &result)
        } else {
            let mut failure = Settlement::new(Outcome::Blocked, STORE_FAILED);
            failure.command_result.clone_from(&result.command_result);
            failure.exit_code = result.exit_code;
            self.report_store_failure(state, failure);
            None
        };

        if !cleaned {
            write_need(
                state,
                &self.info,
                needs::PROCESSES_MAY_REMAIN,
                GROUP_NOT_STOPPED,
                &result,
            );
        }
        stored?;

        let kind = entry_kind.or(match result.outcome {
            Outcome::Blocked => Some("failed"),
            Outcome::Stopped | Outcome::NotStarted => Some(result.outcome.as_str()),
            Outcome::Done => None,
        });
        if let Some(kind) = kind {
            write_need(state, &self.info, kind, &result.cause, &result);
        }

        if let Some(status) = status {
            let guard = LockedRun::acquire(runfile::path(state, &self.info.run_id)?)?;
            if let Some(mut settled) = guard.settled()? {
                settled[field::SETTLED][field::PAPERCLIP_STATUS] = json!(status);
                guard.write_settled(&settled)?;
            } else if let Some(mut active) = guard.active()? {
                active[field::SETTLED][field::PAPERCLIP_STATUS] = json!(status);
                guard.write_active(&active)?;
            }
        }

        Ok(cleaned && status.is_some() && result.outcome == Outcome::Done)
    }
}

fn write_need(state: &Path, info: &RunInfo, kind: &str, cause: &str, result: &Settlement) {
    let entry = needs::settlement_entry(
        (
            info.issue_id.as_deref().unwrap_or_default(),
            &info.run_id,
            info.issue_key.as_deref(),
        ),
        kind,
        cause,
        result,
    );
    let _ = needs::append_or_report(PROGRAM, state, entry);
}

fn record_exists(guard: &LockedRun) -> io::Result<bool> {
    Ok(guard.settled()?.is_some() || guard.active()?.is_some())
}

fn refuse(state: &Path, info: &RunInfo, kind: &str, cause: &str) -> io::Result<Option<Run>> {
    let locked = fs::create_dir_all(runfile::dir(state))
        .and_then(|()| LockedRun::acquire(runfile::path(state, &info.run_id)?));
    record_refusal(state, info, kind, cause, locked).map(|()| None)
}

fn record_refusal(
    state: &Path,
    info: &RunInfo,
    kind: &str,
    cause: &str,
    locked: io::Result<LockedRun>,
) -> io::Result<()> {
    let result = Settlement::new(Outcome::NotStarted, cause);
    let stored = locked.and_then(|locked| {
        if record_exists(&locked)? {
            return Ok(false);
        }

        let mut record = info.record(None);
        record[field::SETTLED] = result.to_json();
        locked.write_settled(&record)?;
        Ok(true)
    });

    if matches!(stored, Ok(false)) {
        return Err(io::Error::other(RUN_ALREADY_RECORDED));
    }
    write_need(state, info, kind, cause, &result);
    eprintln!("flow-wrap: {cause}");
    stored.map(|_| ())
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
    let cwd = env::current_dir();

    let report_lock_failure = |_: &io::Error| {
        run.report_store_failure(
            state,
            Settlement::new(
                Outcome::Blocked,
                "command could not start: run file unavailable",
            ),
        );
    };
    let mut guard = fs::create_dir_all(runfile::dir(state))
        .and_then(|()| LockedRun::acquire(path.clone()))
        .inspect_err(report_lock_failure)?;

    if record_exists(&guard)? {
        return Err(io::Error::other(RUN_ALREADY_RECORDED));
    }

    if let Some(parent) = &run.info.parent_issue_id {
        // Do not hold the run lock across HTTP. Recheck for a winner on reacquire.
        drop(guard);
        let admission = tree::check(&run, parent);

        guard = LockedRun::acquire(path.clone()).inspect_err(report_lock_failure)?;
        if record_exists(&guard)? {
            return Err(io::Error::other(RUN_ALREADY_RECORDED));
        }

        if let Err((kind, cause)) = admission {
            if kind == "api_failed" {
                return record_refusal(state, &run.info, kind, cause, Ok(guard)).map(|()| false);
            }

            eprintln!("flow-wrap: {cause}");
            return run.finish(
                state,
                guard,
                run.info.record(None),
                Settlement::new(Outcome::NotStarted, cause),
                true,
                Some(kind),
            );
        }
    }

    let timing = Timing::new(args.limit)?;
    let failed_start = |guard, cause| {
        run.finish(
            state,
            guard,
            run.info.record(None),
            Settlement::new(Outcome::Blocked, cause),
            true,
            None,
        )
    };

    let (cwd, child, mut gate) = match spawn_unless_stopped(state, || {
        let cwd = cwd
            .ok()
            .filter(|cwd| cwd.to_str().is_some())
            .ok_or("command could not start: working folder is unavailable")?;
        let (child, gate) = spawn_gated(&args.command, &cwd)?;
        Ok((cwd, child, gate))
    }) {
        Ok(spawned) => spawned,
        Err(result) => return run.finish(state, guard, run.info.record(None), result, true, None),
    };

    let identity = match run.identity(child.id() as i32, &timing) {
        Ok(identity) => identity,
        Err(cause) => {
            drop(gate);
            let cleaned = stop_and_reap(child, None).is_ok();
            let finished = failed_start(guard, cause);

            if !cleaned {
                let result = Settlement::new(Outcome::Blocked, cause);
                write_need(
                    state,
                    &run.info,
                    needs::PROCESSES_MAY_REMAIN,
                    GROUP_NOT_STOPPED,
                    &result,
                );
            }
            return finished;
        }
    };

    let mut record = run.info.record(Some(&identity));
    let launch = guard
        .write_active(&record)
        .map_err(|_| {
            Settlement::new(
                Outcome::Blocked,
                "command could not start: run file write failed",
            )
        })
        .and_then(|()| open_gate(state, &guard, &mut record, &cwd, &mut gate));
    drop(gate);

    if let Err(result) = launch {
        let cleaned = stop_and_reap(child, None).is_ok();
        if cleaned {
            record = run.info.record(None);
        } else {
            record[field::WORKSPACE] = Value::Null;
            record[field::CMD_STARTED] = Value::Null;
        }
        return run.finish(state, guard, record, result, cleaned, None);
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
    let mut result = Settlement::new(Outcome::Done, "command and publish step completed");
    let mut publisher = None;
    let mut reported_stop_claim_error = false;

    if let Err(cause) = run_commands(
        args,
        &path,
        &mut identity,
        deadline,
        &mut publisher,
        &mut result,
        &mut reported_stop_claim_error,
    ) {
        result.outcome = Outcome::Blocked;
        result.cause = cause;
    }

    let guard = LockedRun::acquire(path.clone());
    let stop_during_publish = publisher
        .as_ref()
        .is_some_and(|publish| publish.stop_during_publish());
    let reaped = stop_and_reap(child, publisher);
    let guard = guard?;
    let Some(record) = active_record(&guard)? else {
        return Ok(false);
    };

    if let Ok((command, publish)) = &reaped {
        result.command_result = describe_exit(*command);
        result.exit_code = command.code();
        if let Some(status) = publish {
            result.publish_result = Some(describe_exit(*status));
        }
    }

    apply_stop_claim(
        &guard,
        state,
        &run.info.run_id,
        stop_during_publish,
        &mut result,
        &mut reported_stop_claim_error,
    );

    run.finish(state, guard, record, result, reaped.is_ok(), None)
}
