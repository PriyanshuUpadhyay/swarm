use crate::{
    Result, array, check,
    fixture::{
        Fixture, START_MARK, Server, claim_path, finish_path, group_gone, terminate, wrapper_proven,
    },
    gateway, get, log, request, run_is_live, secret_in_argv, text, tree, wait,
};
use paperclip_flow::{
    paperclip::{Client, Response, adapter_env, issue},
    runfile::RunFile,
};
use serde_json::{Value, json};
use std::{env, fs, io, path::PathBuf, thread, time::Duration};

const RECOVERY_WAIT_SECS: u64 = 300;
const AGENT_LOG: &str = "/dev/stderr";
const FREE_WAIT_SECS: u64 = 40;
const HANG_LIMIT_SECS: u64 = 4;
const HOLD_SECS: u64 = 20;

fn kill_wrapper(file: &RunFile) -> Result<()> {
    check(
        wrapper_proven(file)?,
        "run record does not identify a live flow-wrap",
    )?;
    terminate(file.wrapper_pid, libc::SIGKILL)
}

fn log_group_gone(pgid: i32) -> Result<()> {
    log(format!("pgid {pgid} has no members"))
}

fn recover_kill(f: &Fixture, active: &RunFile) -> Result<()> {
    kill_wrapper(active)?;
    log(format!(
        "SIGKILL sent only to wrapper {}",
        active.wrapper_pid
    ))?;

    wait(
        RECOVERY_WAIT_SECS,
        "Needs you entry and empty agent process group",
        || {
            Ok(
                (group_gone(active.pgid)? && f.needs(&active.issue_id, &active.run_id, None)?)
                    .then_some(()),
            )
        },
    )?;
    log_group_gone(active.pgid)
}

#[derive(Clone, Copy)]
pub(super) enum AgentMode {
    Exit0,
    HeldExit0,
    Hang,
    Gateway,
    TreeLead,
}

impl AgentMode {
    const ALL: &[Self] = &[
        Self::Exit0,
        Self::HeldExit0,
        Self::Hang,
        Self::Gateway,
        Self::TreeLead,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Exit0 => "exit0",
            Self::HeldExit0 => "held-exit0",
            Self::Hang => "hang",
            Self::Gateway => "gateway",
            Self::TreeLead => "tree-lead",
        }
    }

    pub(super) fn parse(label: &str) -> Result<Self> {
        Self::ALL
            .iter()
            .copied()
            .find(|mode| mode.label() == label)
            .ok_or_else(|| io::Error::other("unknown agent mode"))
    }
}

#[derive(Clone, Copy)]
enum FreeCall {
    Retry,
    Todo,
    Release,
    Invoke,
}

impl FreeCall {
    const ALL: [Self; 4] = [Self::Retry, Self::Todo, Self::Release, Self::Invoke];

    fn label(self) -> &'static str {
        match self {
            Self::Retry => "retry",
            Self::Todo => "todo",
            Self::Release => "release",
            Self::Invoke => "invoke",
        }
    }

    fn request(self, issue: &str, agent: &str, run: &str) -> (&'static str, String, Value) {
        match self {
            Self::Retry => (
                "POST",
                format!("/api/issues/{issue}/retry"),
                json!({"observedRunId":run,"idempotencyKey":run}),
            ),
            Self::Todo => (
                "PATCH",
                format!("/api/issues/{issue}"),
                json!({(issue::STATUS):issue::TODO}),
            ),
            Self::Release => ("POST", format!("/api/issues/{issue}/release"), json!({})),

            Self::Invoke => (
                "POST",
                format!("/api/agents/{agent}/heartbeat/invoke"),
                json!({"payload":{"issueId":issue}}),
            ),
        }
    }
}

fn free(f: &Fixture) -> Result<()> {
    for candidate in FreeCall::ALL {
        let label = candidate.label();
        let agent = f.agent(label, AgentMode::Hang, 90, "")?;
        let issue = f.issue(&agent, label)?;
        let active = f.active(&issue)?;
        recover_kill(f, &active)?;

        wait(60, "Paperclip to block killed issue", || {
            Ok((f.state(&issue, false)?[issue::STATUS] == issue::BLOCKED).then_some(()))
        })?;
        f.state(&issue, true)?;
        get(
            &f.board,
            &format!("/api/heartbeat-runs/{}", active.run_id),
            true,
        )?;

        let (method, path, body) = candidate.request(&issue, &agent, &active.run_id);
        let response = request(&f.board, method, &path, Some(&body), &[], true)?;
        if response.require_success().is_err() {
            continue;
        }

        match wait_for_new_run(f, &issue, &active.run_id) {
            Ok(run) => {
                log(format!("FREE_CALL {method} {path} {body}; started {run}"))?;
                f.runs(&issue, true)?;
                return Ok(());
            }
            Err(e) if e.kind() == io::ErrorKind::TimedOut => {
                log(e.to_string())?;
                log_wake(f, &issue)?;
            }
            Err(e) => return Err(e),
        }
    }

    Err(io::Error::other(
        "none of the single-call candidates started a new run",
    ))
}

fn log_wake(f: &Fixture, issue: &str) -> Result<()> {
    let wake = get(
        &f.board,
        &format!("/api/issues/{issue}/diagnostics/wakes"),
        true,
    )?;

    if let Some(event) = wake["events"].get(0) {
        log(format!(
            "wake diagnostic: status={} reason={} failureClass={}",
            event["status"], event["reason"], event["failureClass"]
        ))?;
    }
    Ok(())
}

fn find_new_run(f: &Fixture, issue: &str, old_run: &str) -> Result<Option<String>> {
    for row in f.runs(issue, false)? {
        let run = text(&row, "id")?;
        if run != old_run && f.starts(&run)? > 0 {
            return Ok(Some(run));
        }
    }
    Ok(None)
}

fn wait_for_new_run(f: &Fixture, issue: &str, old_run: &str) -> Result<String> {
    wait(
        FREE_WAIT_SECS,
        "new adapter run of the same issue after one call",
        || {
            // A request timeout must abort the check, not advance to the next candidate.
            find_new_run(f, issue, old_run).map_err(io::Error::other)
        },
    )
}

#[derive(Clone, Copy)]
pub(super) enum Check {
    Kill,
    Hang,
    Restart,
    Free,
    Exit0,
    Gateway,
    Tree,
}

impl Check {
    pub(super) const GATEWAY_NAME: &str = "gateway";
    pub(super) const ALL: &[(&str, Self)] = &[
        ("kill", Self::Kill),
        ("hang", Self::Hang),
        ("restart", Self::Restart),
        ("free", Self::Free),
        ("exit0", Self::Exit0),
        (Self::GATEWAY_NAME, Self::Gateway),
        ("tree", Self::Tree),
    ];

    pub(super) fn run(self, server: &mut Server, f: &Fixture, name: &str) -> Result<()> {
        let _watchdog = f.watchdog()?;

        match self {
            Self::Kill => kill(f, &start(f, name, AgentMode::Hang, 120)?),
            Self::Hang => hang(f, &start(f, name, AgentMode::Hang, HANG_LIMIT_SECS)?),
            Self::Restart => {
                let issue = start(f, name, AgentMode::Hang, 120)?;
                restart(server, f, &issue)
            }
            Self::Exit0 => exit0(f, &start(f, name, AgentMode::Exit0, 120)?),

            Self::Free => free(f),
            Self::Gateway => gateway::run(server, f),
            Self::Tree => tree::run(f),
        }
    }
}

fn start(f: &Fixture, name: &str, mode: AgentMode, limit: u64) -> Result<String> {
    let agent = f.agent(name, mode, limit, "")?;
    f.issue(&agent, name)
}

fn no_repeat(f: &Fixture, issue: &str) -> Result<()> {
    check(
        f.observe_starts(issue)? == (1, 1),
        "Paperclip repeated the adapter command or scheduled a repair run",
    )
}

fn exit0(f: &Fixture, issue: &str) -> Result<()> {
    let run = wait(30, "successful wrapper run and done issue", || {
        let rows = f.runs(issue, false)?;
        check(rows.len() <= 1, "Paperclip began a repair run")?;
        if let Some(row) = rows.first()
            && row["status"] == "succeeded"
            && f.state(issue, false)?[issue::STATUS] == issue::DONE
        {
            return text(row, "id").map(Some);
        }
        Ok(None)
    })?;

    let record = f
        .settled(&run)?
        .ok_or_else(|| io::Error::other("missing settled run"))?;

    check(
        record["issue_id"] == issue
            && record["workspace"] == json!(fs::canonicalize(&f.scratch)?)
            && record["settled"]["outcome"] == "done"
            && record["settled"]["command_result"] == "exit 0"
            && record["settled"]["paperclip_status"] == "done",
        "unexpected success result in retained run record",
    )?;

    no_repeat(f, issue)?;
    check(
        f.state(issue, true)?[issue::STATUS] == issue::DONE,
        "issue is no longer done",
    )?;
    check(
        array(&f.comments(issue, true)?)?.len() == 1,
        "expected exactly one issue comment",
    )?;
    Ok(())
}

pub(super) fn checkout(client: &Client, issue: &str, agent: &str) -> Result<Response> {
    request(
        client,
        "POST",
        &format!("/api/issues/{issue}/checkout"),
        Some(&json!({"agentId":agent,"expectedStatuses":[issue::TODO,"in_progress"]})),
        &[],
        true,
    )
}

fn kill(f: &Fixture, issue: &str) -> Result<()> {
    let active = f.active(issue)?;
    let contender = f.agent("checkout contender", AgentMode::Exit0, 30, "")?;
    check(
        checkout(&f.board, issue, &contender)?.status == 409,
        "another agent did not receive a checkout conflict on a held issue",
    )?;

    recover_kill(f, &active)?;
    no_repeat(f, issue)?;
    f.state(issue, true)?;
    Ok(())
}

fn hang(f: &Fixture, issue: &str) -> Result<()> {
    let active = f.active(issue)?;
    let expected = "wrapper timeout, blocked issue, Needs you entry and empty process group";
    wait(RECOVERY_WAIT_SECS, expected, || {
        Ok((f.state(issue, false)?[issue::STATUS] == issue::BLOCKED
            && group_gone(active.pgid)?
            && f.needs(issue, &active.run_id, Some("failed"))?
            && f.settled(&active.run_id)?.is_some()
            && !array(&f.comments(issue, false)?)?.is_empty())
        .then_some(()))
    })?;

    no_repeat(f, issue)?;
    f.state(issue, true)?;
    log_group_gone(active.pgid)?;
    let comments = f.comments(issue, true)?;
    let comments = array(&comments)?;
    check(
        has_time_limit_comment(comments),
        "expected one comment that names the time limit",
    )?;

    let record = f
        .settled(&active.run_id)?
        .ok_or_else(|| io::Error::other("missing settled run"))?;
    check(
        record["settled"]["outcome"] == "blocked"
            && record["settled"]["paperclip_status"] == "blocked",
        "timed-out run did not retain a blocked result",
    )
}

fn has_time_limit_comment(comments: &[Value]) -> bool {
    comments.len() == 1
        && comments[0][issue::COMMENT_BODY]
            .as_str()
            .is_some_and(|body| body.contains("time limit"))
}

fn restart(server: &mut Server, f: &Fixture, issue: &str) -> Result<()> {
    let active = f.active(issue)?;
    let path = format!("/api/heartbeat-runs/{}", active.run_id);
    get(&f.board, &path, true)?;
    log("stopping Paperclip with SIGTERM while its run is running")?;
    server.stop()?;
    server.start()?;

    wait(
        RECOVERY_WAIT_SECS,
        "run to stop reporting running after Paperclip restart",
        || {
            let row = get(&f.board, &path, false)?;
            Ok((row["status"].is_string() && !run_is_live(&row)).then_some(()))
        },
    )?;

    let run = get(&f.board, &path, true)?;
    let watchdog = f.needs(issue, &active.run_id, None)?;
    let comments = array(&f.comments(issue, true)?)?.len();

    let terminator = if run["errorCode"] == "server_shutdown_interrupted" {
        "Paperclip (graceful shutdown)"
    } else if comments != 0 {
        "wrapper (settlement comment present)"
    } else if watchdog {
        "Paperclip (watchdog recovered the process group)"
    } else {
        "Paperclip (no wrapper comment or watchdog entry)"
    };
    log(format!(
        "RESTART_TERMINATOR {terminator} status={} errorCode={} comments={comments} watchdog_entry={watchdog}",
        run["status"], run["errorCode"]
    ))
}

pub(super) fn agent(mode: AgentMode, config: &str) -> Result<()> {
    // flow-wrap passes the agent only an allowlisted environment, so the driver's log variable
    // does not arrive. The boxed agent logs to its stderr, which Paperclip keeps in the run's log,
    // where the driver counts starts and the scan looks for keys: its own work folder is a copy
    // that the settled run removes.
    *crate::LOG.lock().unwrap() = Some(PathBuf::from(AGENT_LOG));
    let scratch = &env::current_dir()?;

    // flow-wrap sets PAPERCLIP_API_URL to agent_api_url, the fixture's proxy to scratch Paperclip.
    let base = env::var(adapter_env::API_URL)
        .map_err(|_| io::Error::other("missing Paperclip API URL"))?;
    let run = env::var(adapter_env::RUN_ID).map_err(|_| io::Error::other("missing run id"))?;
    paperclip_flow::paperclip::path_id(&run)?;
    let api = base
        .trim_end_matches('/')
        .trim_end_matches("/api")
        .to_owned();

    log(format!("{START_MARK} {run}"))?;

    let key = env::var(adapter_env::API_KEY)
        .map_err(|_| io::Error::other("missing Paperclip API key"))?;
    check(
        !key.is_empty() && !secret_in_argv(&key),
        "Paperclip API key is empty or present in argv",
    )?;
    let client = Client::new(&api, Some(&key), Some(&run))?;

    let agent =
        env::var(adapter_env::AGENT_ID).map_err(|_| io::Error::other("missing agent ID"))?;
    let issue = client.issue_for_run(&run)?;
    checkout(&client, &issue, &agent)?.require_success()?;
    fs::File::create(claim_path(scratch, &run))?;

    match mode {
        AgentMode::Exit0 => Ok(()),
        AgentMode::TreeLead => tree::lead(&client, scratch, &issue),

        AgentMode::HeldExit0 => wait(HOLD_SECS, "release of held fixture command", || {
            Ok(finish_path(scratch, &run).is_file().then_some(()))
        }),

        AgentMode::Hang => {
            thread::sleep(Duration::from_secs(600));
            Ok(())
        }
        AgentMode::Gateway => gateway::agent(&client, &run, scratch, config),
    }
}
