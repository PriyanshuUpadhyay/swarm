//! The read-back of each setup row.

use super::{
    Checks, Env, JOBS, Row, State, TRIGGER_BEARER,
    accounts::accounts_row,
    agent::{agent_user_row, box_row},
    client_for, clone_origin, job_target, object,
    routine::{RoutineTargets, routine_targets},
    sources::{LINEAR, SLACK, edge_row, source_row},
    text,
};
use crate::{
    keychain,
    paperclip::{Client, DeploymentMode, READ_KEY, loopback_origin, path_id},
    paperclip_auth::{BOARD_KEY, BRIDGE_KEY},
    runfile::{self, Config},
};
use serde_json::{Map, Value};
use std::{
    io,
    path::Path,
    process::{Command, Stdio},
    time::Instant,
};

/// What the rows read once for all rows.
struct Facts {
    config: Map<String, Value>,
    receiver: Map<String, Value>,
    sources: Map<String, Value>,
    url: Option<String>,
    mode: Option<io::Result<DeploymentMode>>,
    /// The read client; `None` in `authenticated` mode before the read key exists.
    reader: Option<Client>,
}

/// The rows, in the order the owner sets them up. Each row answers; none is an error.
pub fn read(state: &Path, env: &Env, checks: &Checks, deadline: Instant) -> Vec<Row> {
    let mut rows = Vec::new();
    let unreadable = |id, file| Row::new(id, State::Unavailable, format!("{file} is unreadable"));

    let config = match object(&state.join("config.json")) {
        Ok(config) => config,
        Err(_) => return vec![unreadable("paperclip", "config.json")],
    };
    let receiver = object(&state.join("receiver.json"));

    // The Paperclip reads get half the time, so a slow Paperclip leaves time for the local rows
    // and checks, which keep the whole `deadline`.
    let paperclip = Instant::now() + deadline.saturating_duration_since(Instant::now()) / 2;
    let url = text(&config, "paperclip_api_url").map(str::to_owned);
    let mode = url
        .as_deref()
        .map(|url| Client::deployment_mode(url, paperclip));

    let reader = match (&url, &mode) {
        (Some(url), Some(Ok(mode))) => client_for(url, mode, READ_KEY, env, paperclip)
            .ok()
            .flatten(),
        _ => None,
    };
    let facts = Facts {
        config,
        receiver: receiver.as_ref().cloned().unwrap_or_default(),
        sources: object(&state.join("sources.json")).unwrap_or_default(),
        url,
        mode,
        reader,
    };

    rows.push(paperclip_row(&facts));
    let (company, workspace_cwd) = company_row(state, &facts, paperclip, deadline);
    rows.push(company);

    let (routine, targets) = match &receiver {
        Ok(_) => routine_row(
            state,
            &facts,
            env,
            workspace_cwd.as_deref(),
            paperclip,
            deadline,
        ),
        Err(_) => (unreadable("routine", "receiver.json"), None),
    };
    rows.push(routine);

    rows.push(proxy_row(&facts, deadline));
    rows.push(limits_row(&facts));
    rows.push(jobs_row(env, deadline));
    rows.push(keys_row(&facts, env, deadline));

    let user_row = agent_user_row(state, env, deadline);
    let user_ok = user_row.state == State::Ok;
    rows.push(user_row);
    rows.push(box_row(&facts.config, checks, user_ok));
    rows.push(accounts_row(env, targets.as_ref(), deadline));

    rows.push(source_row(
        SLACK,
        &facts.receiver,
        &facts.sources,
        env,
        deadline,
    ));

    rows.push(source_row(
        LINEAR,
        &facts.receiver,
        &facts.sources,
        env,
        deadline,
    ));
    rows.push(edge_row(&facts.receiver, checks));
    rows
}

fn mode_name(mode: &DeploymentMode) -> &'static str {
    match mode {
        DeploymentMode::LocalTrusted => "local_trusted",
        DeploymentMode::Authenticated => "authenticated",
    }
}

fn paperclip_row(facts: &Facts) -> Row {
    let row = |state, detail: String| Row::new("paperclip", state, detail);
    let Some(url) = &facts.url else {
        return row(State::NeedsAction, "No Paperclip address is saved".into())
            .act("paperclip", "Save address");
    };

    match &facts.mode {
        Some(Ok(mode)) => row(State::Ok, format!("{} at {url}", mode_name(mode))),
        _ if loopback_origin(url).is_err() => row(
            State::NeedsAction,
            format!("{url} is not a loopback http address"),
        )
        .act("paperclip", "Save address"),
        _ => row(State::Down, format!("Paperclip does not answer at {url}"))
            .act("paperclip", "Save address"),
    }
}

/// The Paperclip rows wait for a Paperclip that answers and, in `authenticated`, the read key.
fn paperclip_wait(id: &'static str, facts: &Facts) -> Option<Row> {
    if !matches!(facts.mode, Some(Ok(_))) {
        return Some(Row::new(id, State::Waiting, "Set up Paperclip first"));
    }
    facts
        .reader
        .is_none()
        .then(|| Row::new(id, State::Waiting, "No read key yet"))
}

fn get(client: &Client, path: &str, deadline: Instant) -> io::Result<Value> {
    client
        .request_until("GET", path, None, &[], deadline)?
        .require_success()
}

pub(super) fn project_cwd(project: &Value) -> Option<&str> {
    project["primaryWorkspace"]["cwd"]
        .as_str()
        .or_else(|| project["workspaces"][0]["cwd"].as_str())
        .filter(|cwd| !cwd.is_empty())
}

fn company_row(
    state: &Path,
    facts: &Facts,
    paperclip: Instant,
    deadline: Instant,
) -> (Row, Option<String>) {
    let row = |state, detail: String| Row::new("company", state, detail);
    let (Some(company), Some(project)) = (
        text(&facts.config, "company_id"),
        text(&facts.config, "project_id"),
    ) else {
        if !matches!(facts.mode, Some(Ok(_))) {
            return (row(State::Waiting, "Set up Paperclip first".into()), None);
        }
        return (
            row(
                State::NeedsAction,
                "Flow has no Paperclip company yet".into(),
            )
            .act("company", "Create company"),
            None,
        );
    };

    if let Some(wait) = paperclip_wait("company", facts) {
        return (wait, None);
    }

    let reader = facts.reader.as_ref().expect("checked by paperclip_wait");
    let read = (|| {
        let company = get(
            reader,
            &format!("/api/companies/{}", path_id(company)?),
            paperclip,
        )?;
        let project = get(
            reader,
            &format!("/api/projects/{}", path_id(project)?),
            paperclip,
        )?;
        Ok::<_, io::Error>((company, project))
    })();

    let Ok((company, project)) = read else {
        return (
            row(
                State::Down,
                "Paperclip did not return the company and project".into(),
            ),
            None,
        );
    };

    let Some(cwd) = project_cwd(&project) else {
        return (
            row(
                State::NeedsAction,
                "The Flow project has no workspace folder".into(),
            ),
            None,
        );
    };
    let origin = match clone_origin(Path::new(cwd), deadline) {
        Ok(origin) => origin,
        Err(reason) => return (row(State::NeedsAction, format!("{cwd}: {reason}")), None),
    };

    let name = company["name"].as_str().unwrap_or("Flow");
    let status = company["status"].as_str().unwrap_or("unknown");
    if status == "paused" && !runfile::is_stopped(state) {
        return (
            row(
                State::Down,
                format!("{name} is paused in Paperclip while Flow is not stopped"),
            ),
            Some(cwd.to_owned()),
        );
    }

    (
        row(
            State::Ok,
            format!(
                "{name} ({status}), project {}, clone {cwd}, origin {origin}",
                project["name"].as_str().unwrap_or("Flow")
            ),
        ),
        Some(cwd.to_owned()),
    )
}

/// The routine's row, and the `--agent`/`--profile` values of the routine's agent once its
/// flow-wrap command is read.
fn routine_row(
    state: &Path,
    facts: &Facts,
    env: &Env,
    workspace_cwd: Option<&str>,
    paperclip: Instant,
    deadline: Instant,
) -> (Row, Option<RoutineTargets>) {
    let targets = match routine_agent(state, facts, env, workspace_cwd, paperclip) {
        Ok(targets) => targets,
        Err(row) => return (row, None),
    };

    let row = match keychain::exists(TRIGGER_BEARER, env.keychain.as_deref(), deadline) {
        Ok(true) => Row::new(
            "routine",
            State::Ok,
            "Agent runs flow-wrap, routine always_enqueue, trigger bearer stored",
        ),
        Ok(false) => redo_routine("The trigger bearer is not in Keychain".into()),
        Err(_) => Row::new("routine", State::Unavailable, "Keychain could not be read"),
    };
    (row, Some(targets))
}

fn redo_routine(detail: String) -> Row {
    Row::new("routine", State::NeedsAction, detail).act("routine", "Create agent and routine")
}

/// The `--agent`/`--profile` values of the routine's agent, once Paperclip shows that the routine
/// and its agent are Flow's; else the routine's row.
fn routine_agent(
    state: &Path,
    facts: &Facts,
    env: &Env,
    workspace_cwd: Option<&str>,
    paperclip: Instant,
) -> Result<RoutineTargets, Row> {
    let row = |state, detail: &str| Row::new("routine", state, detail);
    let Some(project) = text(&facts.config, "project_id") else {
        return Err(row(State::Waiting, "Create the company first"));
    };

    let (Some(routine), Some(public)) = (
        text(&facts.receiver, "routine_id"),
        text(&facts.receiver, "routine_trigger_id"),
    ) else {
        if !matches!(facts.mode, Some(Ok(_))) {
            return Err(row(State::Waiting, "Set up Paperclip first"));
        }
        return Err(redo_routine("Flow has no agent and routine yet".into()));
    };
    if let Some(wait) = paperclip_wait("routine", facts) {
        return Err(wait);
    }

    let reader = facts.reader.as_ref().expect("checked by paperclip_wait");
    let Ok(found) =
        path_id(routine).and_then(|id| get(reader, &format!("/api/routines/{id}"), paperclip))
    else {
        return Err(row(State::Down, "Paperclip did not return the routine"));
    };

    let wrong = |field: &str| redo_routine(format!("The routine's {field} is not Flow's"));
    if found["projectId"] != project {
        return Err(wrong("project"));
    }
    if found["concurrencyPolicy"] != "always_enqueue" {
        return Err(wrong("concurrencyPolicy (always_enqueue)"));
    }
    if found["activityGatePolicy"] != "always" {
        return Err(wrong("activityGatePolicy (always)"));
    }

    let trigger = found["triggers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|trigger| {
            trigger["publicId"] == public
                && trigger["kind"] == "webhook"
                && trigger["signingMode"] == "bearer"
                && trigger["enabled"] == true
        });
    if trigger.is_none() {
        return Err(wrong("webhook trigger (bearer, enabled)"));
    }

    let agent = found["assigneeAgentId"].as_str().unwrap_or_default();
    let Ok(agent) =
        path_id(agent).and_then(|id| get(reader, &format!("/api/agents/{id}"), paperclip))
    else {
        return Err(row(
            State::Down,
            "Paperclip did not return the routine's agent",
        ));
    };

    let wrap = env.flow_bin.join("flow-wrap");
    let config = &agent["adapterConfig"];
    if agent["adapterType"] != "process" || config["command"] != wrap.to_string_lossy().as_ref() {
        return Err(wrong("agent command (flow-wrap)"));
    }

    let state_arg = state.to_string_lossy();
    let args = config["args"].as_array();
    if !args.is_some_and(|args| {
        args.len() > 2 && args[0] == crate::cli::STATE_DIR && args[1] == state_arg.as_ref()
    }) {
        return Err(wrong("agent --state-dir"));
    }

    if let Some(expected_cwd) = workspace_cwd
        && config["cwd"].as_str() != Some(expected_cwd)
    {
        return Err(wrong("agent working folder"));
    }

    Ok(routine_targets(args.into_iter().flatten()))
}

fn proxy_row(facts: &Facts, deadline: Instant) -> Row {
    let row = |state, detail: String| Row::new("proxy", state, detail);
    let Some(url) = text(&facts.config, "agent_api_url") else {
        return row(State::NeedsAction, "No flow-proxy address is saved".into())
            .act("proxy", "Save address");
    };

    let answer = Client::new(url, None, None)
        .and_then(|client| client.request_until("GET", "/api/agents/me", None, &[], deadline));
    match answer {
        Ok(answer)
            if answer.status == 401 && answer.body["error"] == "swarm proxy: bearer required" =>
        {
            row(State::Ok, format!("flow-proxy answers at {url}"))
        }
        Ok(answer) => row(
            State::Down,
            format!(
                "{url} answered HTTP {} and is not flow-proxy",
                answer.status
            ),
        )
        .act("proxy", "Save address"),
        Err(_) => row(State::Down, format!("flow-proxy does not answer at {url}"))
            .act("proxy", "Save address"),
    }
}

/// The limits that flow-wrap and the ask-first sweep read, by their own reader; empty fields keep
/// the saved ones.
fn limits_row(facts: &Facts) -> Row {
    let row =
        |state, detail: String| Row::new("limits", state, detail).act("limits", "Change limits");
    if text(&facts.config, "project_id").is_none() {
        return Row::new("limits", State::Waiting, "Create the company first");
    }

    let read = Config::from_value(&Value::Object(facts.config.clone())).and_then(|config| {
        let ask = config.ask_first_deadline_secs()?;
        Ok((config.tree_task_limit, ask))
    });

    match read {
        Ok((tree, ask)) => {
            let wait = if ask % 60 == 0 {
                format!("{} min", ask / 60)
            } else {
                format!("{ask} s")
            };

            row(
                State::Ok,
                format!("Up to {tree} tasks in a tree; ask-first requests wait {wait}"),
            )
        }
        Err(error) => row(State::NeedsAction, error.to_string()),
    }
}

fn jobs_row(env: &Env, deadline: Instant) -> Row {
    let mut missing = Vec::new();
    let mut running = Vec::new();
    for job in JOBS {
        let output = crate::group::output_until(
            Command::new(&env.launchctl)
                .args(["print", &job_target(job)])
                .stdin(Stdio::null())
                .stderr(Stdio::null()),
            deadline,
            1024 * 1024,
        );

        let pid = match output {
            Ok((status, text)) if status.success() => String::from_utf8_lossy(&text)
                .lines()
                .find_map(|line| line.trim().strip_prefix("pid = ").map(str::to_owned)),
            _ => {
                missing.push(job);
                continue;
            }
        };
        match pid {
            Some(pid) => running.push(format!("{job} {pid}")),
            None => missing.push(job),
        }
    }

    if missing.is_empty() {
        Row::new(
            "jobs",
            State::Ok,
            format!("Running: {}", running.join(", ")),
        )
    } else {
        Row::new(
            "jobs",
            State::NeedsAction,
            format!("Not running: {}", missing.join(", ")),
        )
        .act("jobs", "Show steps")
    }
}

fn keys_row(facts: &Facts, env: &Env, deadline: Instant) -> Row {
    let row = |state, detail: &str| Row::new("keys", state, detail);
    let Some(Ok(mode)) = &facts.mode else {
        return row(State::Waiting, "Set up Paperclip first");
    };
    if text(&facts.config, "company_id").is_none() {
        return row(State::Waiting, "Create the company first");
    }

    let has = |service| keychain::exists(service, env.keychain.as_deref(), deadline);
    let (Ok(bridge), Ok(board), Ok(read)) = (has(BRIDGE_KEY), has(BOARD_KEY), has(READ_KEY)) else {
        return row(State::Unavailable, "Keychain could not be read");
    };

    match mode {
        DeploymentMode::LocalTrusted if bridge => row(
            State::Waiting,
            "Bridge key stored: switch Paperclip to authenticated and restart it",
        )
        .act("keys", "Make keys"),
        DeploymentMode::LocalTrusted => row(
            State::Ok,
            "local_trusted needs no key; make the bridge key before a switch to authenticated",
        )
        .act("keys", "Make keys"),

        DeploymentMode::Authenticated if board && read => {
            row(State::Ok, "Board and read keys stored").act("keys", "Make keys")
        }
        DeploymentMode::Authenticated if bridge => {
            row(State::NeedsAction, "Run Make keys again after the switch").act("keys", "Make keys")
        }
        DeploymentMode::Authenticated => row(
            State::NeedsAction,
            "No board or read key; Make keys needs the bridge key of local_trusted mode",
        )
        .act("keys", "Make keys"),
    }
}
