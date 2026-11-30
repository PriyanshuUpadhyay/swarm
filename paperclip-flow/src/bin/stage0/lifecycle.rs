use crate::{
    Result, WINDOW, api_url, array, check, fail,
    fixture::{Fixture, Server, group_gone, terminate, wrapper_proven},
    gateway, get, log, request, secret_in_argv, send, text, wait,
};
use paperclip_flow::{paperclip::Client, runfile::RunFile};
use serde_json::{Value, json};
use std::{env, fs, io::Write, path::Path, thread, time::Duration};

fn kill_wrapper(file: &RunFile) -> Result<()> {
    check(
        wrapper_proven(file)?,
        "run record does not identify a live flow-wrap",
    )?;
    terminate(file.wrapper_pid, libc::SIGKILL)
}

fn recover_kill(f: &Fixture, active: &RunFile) -> Result<()> {
    kill_wrapper(active)?;
    log(format!(
        "SIGKILL sent only to wrapper {}",
        active.wrapper_pid
    ))?;

    wait(
        WINDOW,
        "Needs you entry and empty agent process group",
        || {
            Ok(
                (group_gone(active.pgid)? && f.needs(&active.issue_id, &active.run_id)?)
                    .then_some(()),
            )
        },
    )?;
    log(format!("pgid {} has no members", active.pgid))
}

fn free(f: &Fixture) -> Result<()> {
    for (method, suffix) in [
        ("POST", "retry"),
        ("PATCH", "todo"),
        ("POST", "release"),
        ("POST", "invoke"),
    ] {
        let agent = f.agent(suffix, "hang", 90, "")?;
        let issue = f.issue(&agent, suffix)?;
        let active = f.active(&issue)?;
        recover_kill(f, &active)?;

        wait(60, "Paperclip to block killed issue", || {
            Ok((f.state(&issue, false)?["status"] == "blocked").then_some(()))
        })?;
        f.state(&issue, true)?;
        get(
            &f.board,
            &format!("/api/heartbeat-runs/{}", active.run_id),
            true,
        )?;

        let (path, body) = match suffix {
            "retry" => (
                format!("/api/issues/{issue}/retry"),
                json!({"observedRunId":active.run_id,"idempotencyKey":active.run_id}),
            ),
            "todo" => (format!("/api/issues/{issue}"), json!({"status":"todo"})),
            "release" => (format!("/api/issues/{issue}/release"), json!({})),
            _ => (
                format!("/api/agents/{agent}/heartbeat/invoke"),
                json!({"payload":{"issueId":issue}}),
            ),
        };

        let (status, _) = request(&f.board, method, &path, Some(&body), &[], true)?;
        if !(200..300).contains(&status) {
            continue;
        }

        match wait_for_new_run(f, &issue, &active.run_id) {
            Ok(run) => {
                log(format!("FREE_CALL {method} {path} {body}; started {run}"))?;
                f.runs(&issue, true)?;
                return Ok(());
            }
            Err(e) if e.to_string().starts_with("timed out waiting for") => {
                log(e.to_string())?;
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
            }
            Err(e) => return Err(e),
        }
    }
    Err(fail("none of the single-call candidates started a new run"))
}

fn wait_for_new_run(f: &Fixture, issue: &str, old_run: &str) -> Result<String> {
    wait(
        40,
        "new adapter run of the same issue after one call",
        || {
            for row in f.runs(issue, false)? {
                let run = text(&row, "id")?;
                if run != old_run && f.starts(&run)? > 0 {
                    return Ok(Some(run));
                }
            }
            Ok(None)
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
}

impl Check {
    pub(super) const ALL: &[(&str, Self)] = &[
        ("kill", Self::Kill),
        ("hang", Self::Hang),
        ("restart", Self::Restart),
        ("free", Self::Free),
        ("exit0", Self::Exit0),
        ("gateway", Self::Gateway),
    ];

    pub(super) fn run(self, server: &mut Server, f: &Fixture, name: &str) -> Result<()> {
        let _watchdog = f.watchdog()?;
        let (mode, limit) = match self {
            Self::Free => return free(f),
            Self::Gateway => return gateway::run(server, f),
            Self::Exit0 => ("exit0", 120),
            Self::Hang => ("hang", 4),
            Self::Kill | Self::Restart => ("hang", 120),
        };

        let agent = f.agent(name, mode, limit, "")?;
        let issue = f.issue(&agent, name)?;
        match self {
            Self::Kill => kill(f, &issue),
            Self::Hang => hang(f, &issue),
            Self::Restart => restart(server, f, &issue),
            Self::Exit0 => exit0(f, &issue),
            Self::Free | Self::Gateway => unreachable!(),
        }
    }
}

fn no_repeat(f: &Fixture, issue: &str) -> Result<()> {
    check(
        f.observe_starts(issue)? == (1, 1),
        "Paperclip repeated the adapter command or scheduled a repair run",
    )
}

fn exit0(f: &Fixture, issue: &str) -> Result<()> {
    wait(30, "successful wrapper run and done issue", || {
        let rows = f.runs(issue, false)?;
        check(rows.len() <= 1, "Paperclip began a repair run")?;
        Ok((rows.first().is_some_and(|r| r["status"] == "succeeded")
            && f.state(issue, false)?["status"] == "done")
            .then_some(()))
    })?;

    no_repeat(f, issue)?;
    check(
        f.state(issue, true)?["status"] == "done",
        "issue is no longer done",
    )?;
    check(
        array(&f.comments(issue, true)?)?.len() == 1,
        "expected exactly one issue comment",
    )
}

fn kill(f: &Fixture, issue: &str) -> Result<()> {
    let active = f.active(issue)?;
    let contender = f.agent("checkout contender", "exit0", 30, "")?;
    let (status, _) = request(
        &f.board,
        "POST",
        &format!("/api/issues/{issue}/checkout"),
        Some(&json!({"agentId":contender,"expectedStatuses":["todo","in_progress"]})),
        &[],
        true,
    )?;
    check(
        status == 409,
        "another agent did not receive a checkout conflict on a held issue",
    )?;

    recover_kill(f, &active)?;
    no_repeat(f, issue)?;
    f.state(issue, true)?;
    Ok(())
}

fn hang(f: &Fixture, issue: &str) -> Result<()> {
    let active = f.active(issue)?;
    wait(
        WINDOW,
        "wrapper timeout, blocked issue and empty process group",
        || {
            Ok((f.state(issue, false)?["status"] == "blocked"
                && group_gone(active.pgid)?
                && !array(&f.comments(issue, false)?)?.is_empty())
            .then_some(()))
        },
    )?;

    no_repeat(f, issue)?;
    f.state(issue, true)?;
    log(format!("pgid {} has no members", active.pgid))?;
    let comments = f.comments(issue, true)?;
    let comments = array(&comments)?;
    check(
        comments.len() == 1
            && comments[0]["body"]
                .as_str()
                .is_some_and(|s| s.contains("time limit")),
        "expected one comment that names the time limit",
    )?;

    let entry = f.needs(issue, &active.run_id)?;
    log(format!(
        "Needs you entry: {entry} (required when an API call fails; not required when the wrapper settles successfully)"
    ))
}

fn restart(server: &mut Server, f: &Fixture, issue: &str) -> Result<()> {
    let active = f.active(issue)?;
    let path = format!("/api/heartbeat-runs/{}", active.run_id);
    get(&f.board, &path, true)?;
    log("stopping Paperclip with SIGTERM while its run is running")?;
    server.stop()?;
    server.start()?;

    wait(
        WINDOW,
        "run to stop reporting running after Paperclip restart",
        || {
            let row = get(&f.board, &path, false)?;
            Ok((row
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|status| status != "running" && status != "queued"))
            .then_some(()))
        },
    )?;

    let run = get(&f.board, &path, true)?;
    let watchdog = f.needs(issue, &active.run_id)?;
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

pub(super) fn agent(mode: &str, scratch: &Path, config: &str) -> Result<()> {
    let base = env::var("PAPERCLIP_API_URL").map_err(|_| fail("missing Paperclip API URL"))?;
    let run = env::var("PAPERCLIP_RUN_ID").map_err(|_| fail("missing run id"))?;
    paperclip_flow::paperclip::path_id(&run)?;
    let api = api_url();
    check(
        base.trim_end_matches('/').trim_end_matches("/api") == api,
        "agent is not attached to scratch Paperclip",
    )?;

    let mut out = fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(scratch.join("starts"))?;
    out.write_all(format!("{run}\n").as_bytes())?;

    let key = env::var("PAPERCLIP_API_KEY").map_err(|_| fail("missing Paperclip API key"))?;
    check(
        !key.is_empty() && !secret_in_argv(&key),
        "Paperclip API key is empty or present in argv",
    )?;
    let agent = env::var("PAPERCLIP_AGENT_ID").map_err(|_| fail("missing agent ID"))?;
    let client = Client::new(&api, Some(&key), Some(&run))?;
    let issue = client.issue_for_run(&run)?;
    send(
        &client,
        "POST",
        &format!("/api/issues/{issue}/checkout"),
        json!({"agentId":agent,"expectedStatuses":["todo","in_progress"]}),
    )?;
    fs::File::create(scratch.join(format!("claimed-{run}")))?;

    match mode {
        "exit0" => Ok(()),
        "hang" => {
            thread::sleep(Duration::from_secs(600));
            Ok(())
        }
        "gateway" => gateway::agent(&client, &run, scratch, config),
        _ => Err(fail("unknown agent mode")),
    }
}
