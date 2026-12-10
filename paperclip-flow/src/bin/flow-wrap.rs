#[path = "wrap/args.rs"]
mod args;
#[path = "wrap/boundary.rs"]
mod boundary;
#[path = "wrap/commands.rs"]
mod commands;
#[path = "wrap/git.rs"]
mod git;
#[path = "wrap/limit.rs"]
mod limit;
#[path = "wrap/login.rs"]
mod login;
#[path = "wrap/output.rs"]
mod output;
#[path = "wrap/owner_push.rs"]
mod owner_push;
#[path = "wrap/places.rs"]
mod places;
#[path = "wrap/profile.rs"]
mod profile;
#[path = "wrap/publish.rs"]
mod publish;
#[path = "wrap/settle.rs"]
mod settle;
#[path = "wrap/start_env.rs"]
mod start_env;
#[path = "wrap/supervise.rs"]
mod supervise;
#[path = "wrap/switch.rs"]
mod switch;
#[path = "wrap/text.rs"]
mod text;
#[path = "wrap/timing.rs"]
mod timing;
#[path = "wrap/tree.rs"]
mod tree;

use args::{Args, Check, parse, state_and_check, usage};
use commands::{
    EXEC_GATED, FLOW_STOPPED, Gated, StartError, catch_stop_signals, exec_gated, find_member,
    open_gate, spawn_gated, spawn_unless_stopped, stop_and_reap, stop_signalled,
};
use output::Output;
use paperclip_flow::{
    agent_user,
    cli::{self, is_help},
    group, needs,
    paperclip::{BOARD_KEY_ENV, Client, adapter_env, admission_deadline, issue, path_id},
    runfile::{self, Config, LockedRun, Outcome, RunFile, RunInfo, Settlement, field, unix_secs},
};
use serde_json::{Value, json};
use settle::{record_exists, record_refusal, refuse, write_need};
use std::{
    env, fs, io,
    path::Path,
    process::{ExitCode, Stdio},
    thread,
    time::{Duration, Instant},
};
use switch::{Attempt, Switch};
use timing::Timing;

const GROUP_NOT_STOPPED: &str = "wrapper could not stop the process group; processes may remain";
const PROGRAM: &str = "flow-wrap";
const RUN_ALREADY_RECORDED: &str = "a record for this run already exists";
const START_RUNNING: &str = "another start of this run is still running";
const STORE_FAILED: &str = "run file write failed";
/// How long a start waits for another start of the same run ID.
const START_LOCK_WAIT: Duration = Duration::from_secs(10);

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

    // The agent side, which sudo starts as the agent user with an environment of its own.
    if args.peek().is_some_and(|arg| arg == agent_user::AS_AGENT) {
        args.next();
        return agent_user::agent_side(args.collect());
    }

    if args
        .peek()
        .is_some_and(|arg| arg == cli::PRINT_AGENT_USER_FACTS)
    {
        println!("{}", agent_user::facts());
        return ExitCode::SUCCESS;
    }

    let publish_env = match start_env::restart_with_own_env() {
        Ok(publish_env) => publish_env,
        Err(error) => {
            eprintln!("flow-wrap: could not start again with its own environment ({error})");
            return ExitCode::FAILURE;
        }
    };

    if let Some(approve) = args.peek().and_then(|arg| match arg.to_str()? {
        cli::PUSH_APPROVED => Some(true),
        cli::PUSH_REFUSED => Some(false),
        _ => None,
    }) {
        args.next();
        catch_stop_signals();
        return owner_push::owner_push(approve, args, &publish_env);
    }

    let args: Vec<_> = args.collect();
    match state_and_check(&args) {
        Some((state, Check::AgentUser)) => return report_agent_user(&state),
        Some((state, Check::Probe)) => return report_probe(&state),
        None => (),
    }

    let Some(args) = parse(args.into_iter()) else {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    };

    catch_stop_signals();
    match run(args, &publish_env) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(error) => {
            eprintln!("flow-wrap: {error}");
            ExitCode::FAILURE
        }
    }
}

/// `--check-agent-user`: one line, `agent user: ok` or its cause.
fn report_agent_user(state: &Path) -> ExitCode {
    match boundary::check_agent_user(state) {
        Ok(()) => {
            println!("agent user: ok");
            ExitCode::SUCCESS
        }
        Err(cause) => {
            println!("agent user: {cause}");
            ExitCode::FAILURE
        }
    }
}

/// `--probe`: one JSON line `{"ok", "checks": [{"name", "ok", "seen"}]}`, and success only when
/// every check passes. A box that does not start is one failed check named `start`.
fn report_probe(state: &Path) -> ExitCode {
    let checks = boundary::box_probe(state).unwrap_or_else(|cause| {
        vec![boundary::BoxCheck {
            name: "start",
            ok: false,
            seen: cause.into(),
        }]
    });
    let ok = checks.iter().all(|check| check.ok);
    let checks: Vec<_> = checks
        .iter()
        .map(|check| json!({"name": check.name, "ok": check.ok, "seen": check.seen}))
        .collect();

    println!("{}", json!({"ok": ok, "checks": checks}));
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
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
        let parent = paperclip_flow::paperclip::parent_id(&issue);
        info.parent_issue_id = parent.as_ref().ok().copied().flatten().map(str::to_owned);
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
}

fn run(args: Args, publish_env: &start_env::PublishEnv) -> io::Result<bool> {
    let Some(mut run) = Run::connect(&args.state)? else {
        return Ok(false);
    };
    let state = &args.state;
    let path = runfile::path(state, &run.info.run_id)?;

    // One start of a run at a time: a second start with the same run ID waits here until the
    // first has recorded the run, and then finds its record, so it makes no run folder of its
    // own and refuses nothing.
    fs::create_dir_all(runfile::dir(state))?;
    let start_deadline = Instant::now() + START_LOCK_WAIT;
    let start_lock = runfile::start_lock(state, &run.info.run_id, start_deadline).map_err(
        |error| match error.kind() {
            io::ErrorKind::TimedOut => io::Error::other(START_RUNNING),
            _ => error,
        },
    )?;

    // Records are written whole by a rename, so this read needs no run lock, which another
    // process may hold for a while.
    if path.exists() || runfile::settled(&path).exists() {
        return Err(io::Error::other(RUN_ALREADY_RECORDED));
    }

    // The boundary checks call the network and start a process, so they run before the run lock.
    // A refusal is recorded under the locks, as every other start result is.
    let cwd = env::current_dir()
        .ok()
        .filter(|cwd| cwd.to_str().is_some())
        .ok_or(StartError::Failed(
            "command could not start: working folder is unavailable",
        ));

    // A stopped Flow starts no check; spawn_unless_stopped settles the run below.
    let config = run.info.config.as_ref();
    let checked = cwd.and_then(|cwd| {
        if runfile::is_stopped(state) {
            return Err(StartError::Failed(FLOW_STOPPED));
        }

        let (agent, command) = match &args.target {
            Some(cli::WrapTarget::Profile(name)) => {
                let stopped = || stop_signalled() || runfile::is_stopped(state);
                let (agent, command) = profile::resolve(name, &args.command[0], &stopped)
                    .map_err(StartError::Refused)?;
                (Some(agent), command)
            }
            Some(cli::WrapTarget::Agent(agent)) => (Some(*agent), args.command.clone()),
            None => (None, args.command.clone()),
        };

        let start = boundary::Start {
            state,
            run_id: &run.info.run_id,
            work: &cwd,
            agent,
            limit_secs: args.limit,
            paperclip_url: run.info.api_url.as_deref().unwrap_or_default(),
            proxy_url: config.and_then(|config| config.agent_api_url.as_deref()),
            publish_port: config.and_then(|config| config.publish_loopback_port),
            publish_env,
            command: &command,
        };
        let checked = boundary::check(start).map_err(StartError::Refused)?;
        Ok((cwd, command, checked))
    });

    // The checks have their own budgets, so the tree reads get a fresh admission deadline.
    run.admission_deadline = admission_deadline();

    let report_lock_failure = |_: &io::Error| {
        run.report_store_failure(
            state,
            Settlement::new(
                Outcome::Blocked,
                "command could not start: run file unavailable",
            ),
        );
    };
    let guard = fs::create_dir_all(runfile::dir(state))
        .and_then(|()| LockedRun::acquire(path.clone()))
        .inspect_err(report_lock_failure)?;

    if record_exists(&guard)? {
        return Err(io::Error::other(RUN_ALREADY_RECORDED));
    }

    let Some(tree::Admitted {
        run_lock: guard,
        tree_lock,
    }) = tree::admit(&run, state, &path, guard, report_lock_failure)?
    else {
        return Ok(false);
    };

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

    // `_folder` removes the run folder when this function returns, after the run has settled.
    let (cwd, attempt, mut gate, publish, _folder) = match spawn_unless_stopped(state, || {
        let (cwd, command, checked) = checked?;
        let gated = boundary::prepare(checked, run.info.issue_id.as_deref(), &command)
            .map_err(StartError::Refused)?;

        // A claude or codex attempt's output goes through flow-wrap, which reads its usage limit.
        // Its readers start first: with none, the run keeps flow-wrap's output and has no switch.
        let output = gated
            .account
            .as_ref()
            .and_then(|account| Output::start(account.agent));
        let (output, stdout, stderr) = match output {
            Some((output, stdout, stderr)) => (Some(output), stdout, stderr),
            None => (None, Stdio::inherit(), Stdio::inherit()),
        };

        let (child, gate) = spawn_gated(Gated {
            as_agent: true,
            command: &gated.command,
            env: &gated.env,
            cwd: &gated.publish.copy,
            stdin: Stdio::inherit(),
            stdout,
            stderr,
            fds: Vec::new(),
        })
        .map_err(StartError::Failed)?;

        let cmd_len = command.len();
        let switch = gated.account.zip(output).map(|(account, output)| {
            Switch::new(account, gated.command, cmd_len, gated.env, output)
        });
        let attempt = Attempt {
            child,
            switch,
            deadline: timing.deadline,
        };
        Ok((cwd, attempt, gate, gated.publish, gated.folder))
    }) {
        Ok(spawned) => spawned,

        Err((result, kind)) => {
            drop(tree_lock);
            return run.finish(state, guard, run.info.record(None), result, true, kind);
        }
    };

    let identity = match run.identity(attempt.child.id() as i32, &timing) {
        Ok(identity) => identity,
        Err(cause) => {
            drop(gate);
            let cleaned = stop_and_reap(attempt.child, None, &publish.run).is_ok();
            drop(tree_lock);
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
        let cleaned = stop_and_reap(attempt.child, None, &publish.run).is_ok();
        if cleaned {
            record = run.info.record(None);
        } else {
            record[field::WORKSPACE] = Value::Null;
            record[field::CMD_STARTED] = Value::Null;
        }
        drop(tree_lock);
        return run.finish(state, guard, record, result, cleaned, None);
    }
    drop(tree_lock);
    drop(guard);
    drop(start_lock);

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

        supervise::supervise(&run, &args, &publish, path, identity, attempt)
    })
}
