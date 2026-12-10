//! The setup row "Create agent and routine": the Flow agent, its routine and the routine's
//! bearer webhook trigger in Paperclip.

use super::{
    AGENT_NAME, Env, ROUTINE_TITLE, SetupError, TIME_LIMIT_SECS, TRIGGER_BEARER,
    actions::{Board, board, id_of, map, named, store_secret},
    object, restart_receiver,
    rows::project_cwd,
    text,
    write::write_receiver,
};
use crate::{cli, keychain, paperclip::path_id, push_answer::OWNER_PUSH_LIMIT};
use serde_json::{Value, json};
use std::{path::Path, time::Instant};

/// Make or repair the agent, the routine and its webhook trigger; store the trigger bearer in
/// Keychain (it never reaches a screen) and save the routine in `receiver.json`.
pub(super) fn routine(state: &Path, env: &Env, deadline: Instant) -> Result<String, SetupError> {
    let config = object(&state.join("config.json"))?;
    let (Some(company), Some(project)) = (text(&config, "company_id"), text(&config, "project_id"))
    else {
        return Err(SetupError::Invalid("create the company first".into()));
    };
    let (company, project) = (path_id(company)?.to_owned(), path_id(project)?.to_owned());
    let board = board(state, env, deadline)?;

    let project_info = board.call(
        "GET",
        &format!("/api/projects/{project}"),
        None,
        "Reading the project",
    )?;
    let Some(cwd) = project_cwd(&project_info) else {
        return Err(SetupError::Invalid(
            "the Flow project has no workspace folder".into(),
        ));
    };

    let agent = agent(&board, &company, cwd, state, env)?;
    let routine = flow_routine(&board, &company, &project, &agent)?;
    let (public, secret) = trigger(&board, &routine, state, env)?;

    let fields = map([
        ("routine_id", json!(routine)),
        ("routine_trigger_id", json!(public)),
        ("paperclip_api_url", json!(board.url)),
    ]);
    write_receiver(state, fields, || match &secret {
        Some(secret) => store_secret(TRIGGER_BEARER, Some(secret), env, deadline),
        None => Ok(()),
    })?;
    Ok(restart_receiver(env, deadline))
}

/// The Flow agent: it runs flow-wrap, which runs `/usr/bin/true` until Phase 1 gives it work.
fn agent(
    board: &Board,
    company: &str,
    cwd: &str,
    state: &Path,
    env: &Env,
) -> Result<String, SetupError> {
    let adapter = json!({
        "command": env.flow_bin.join("flow-wrap"),
        "args": [cli::STATE_DIR, state, cli::TIME_LIMIT_SECS, TIME_LIMIT_SECS.to_string(),
            cli::COMMAND_START, "/usr/bin/true"],
        // Paperclip's process adapter uses adapterConfig.cwd (not the project workspace) and
        // otherwise falls back to the server's own working directory.
        "cwd": cwd,
        // The time limit, the owner's push and a minute of margin.
        "timeoutSec": TIME_LIMIT_SECS + OWNER_PUSH_LIMIT.as_secs() + 60, "graceSec": 30,
    });
    let path = format!("/api/companies/{company}/agents");
    let agents = board.call("GET", &path, None, "Listing agents")?;

    let Some(agent) = named(&agents, "name", AGENT_NAME) else {
        let body = json!({"name": AGENT_NAME, "adapterType": "process", "adapterConfig": adapter});
        return board.make(&path, body, "Making the agent");
    };
    let body =
        json!({"adapterType": "process", "adapterConfig": adapter, "replaceAdapterConfig": true});
    board.call(
        "PATCH",
        &format!("/api/agents/{agent}"),
        Some(body),
        "Changing the agent",
    )?;
    Ok(agent)
}

/// The Flow routine, which queues each wake for `agent`.
fn flow_routine(
    board: &Board,
    company: &str,
    project: &str,
    agent: &str,
) -> Result<String, SetupError> {
    let policy = json!({
        "title": ROUTINE_TITLE, "projectId": project, "assigneeAgentId": agent,
        "concurrencyPolicy": "always_enqueue", "activityGatePolicy": "always",
    });
    let path = format!("/api/companies/{company}/routines");
    let routines = board.call("GET", &path, None, "Listing routines")?;

    let Some(routine) = named(&routines, "title", ROUTINE_TITLE) else {
        return board.make(&path, policy, "Making the routine");
    };
    let path = format!("/api/routines/{routine}");
    board.call("PATCH", &path, Some(policy), "Changing the routine")?;
    Ok(routine)
}

/// The routine's enabled bearer webhook trigger: its public ID, and a new bearer when this made
/// or rotated one. The bearer is shown once, so a trigger whose bearer is not stored gets a new one.
fn trigger(
    board: &Board,
    routine: &str,
    state: &Path,
    env: &Env,
) -> Result<(String, Option<String>), SetupError> {
    let path = format!("/api/routines/{routine}");
    let found = board.call("GET", &path, None, "Reading the routine")?;
    let trigger = found["triggers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|trigger| {
            trigger["kind"] == "webhook"
                && trigger["signingMode"] == "bearer"
                && trigger["enabled"] == true
        });

    let receiver = object(&state.join("receiver.json"))?;
    let saved = trigger
        .filter(|trigger| trigger["publicId"].as_str() == text(&receiver, "routine_trigger_id"));
    if let Some(saved) = saved {
        let stored = keychain::exists(TRIGGER_BEARER, env.keychain.as_deref(), board.deadline)
            .map_err(|_| SetupError::Local("Keychain could not be read".into()))?;
        if stored {
            let public = saved["publicId"].as_str().unwrap_or_default();
            return Ok((public.to_owned(), None));
        }
    }

    let (public, secret) = match trigger {
        Some(trigger) => {
            let id = id_of(trigger, "Reading the trigger")?;
            let path = format!("/api/routine-triggers/{id}/rotate-secret");
            let rotated = board.call(
                "POST",
                &path,
                Some(json!({})),
                "Rotating the trigger bearer",
            )?;
            (
                trigger["publicId"].clone(),
                rotated["secretMaterial"]["webhookSecret"].clone(),
            )
        }

        None => {
            let body = json!({"kind": "webhook", "signingMode": "bearer"});
            let path = format!("/api/routines/{routine}/triggers");
            let made = board.call("POST", &path, Some(body), "Making the trigger")?;
            (
                made["trigger"]["publicId"].clone(),
                made["secretMaterial"]["webhookSecret"].clone(),
            )
        }
    };

    let public = public
        .as_str()
        .filter(|id| path_id(id).is_ok())
        .ok_or_else(|| SetupError::Paperclip("Paperclip returned no trigger ID".into()))?;
    // Without the bearer the receiver cannot call the trigger, so a reply with none fails here.
    let secret = secret
        .as_str()
        .ok_or_else(|| SetupError::Paperclip("Paperclip returned no trigger bearer".into()))?;
    Ok((public.to_owned(), Some(secret.to_owned())))
}

/// What the routine row learned about the routine agent's `flow-wrap` target.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum RoutineTarget {
    /// Routine row did not read a valid agent yet; `accounts` waits.
    Unread,
    /// Valid `flow-wrap` command with neither `--agent` nor `--profile`.
    Raw,
    /// Valid `flow-wrap` command with a parsed `--agent` or `--profile`.
    Target(cli::WrapTarget),
}

/// Parse the routine agent's `flow-wrap` arguments using the same grammar as `flow-wrap` itself
/// (`cli::parse_wrap_args`), returning the target or which field failed validation.
pub(super) fn routine_target(args: &[Value], state: &Path) -> Result<RoutineTarget, &'static str> {
    let raw: Option<Vec<std::ffi::OsString>> = args
        .iter()
        .map(|arg| arg.as_str().map(std::ffi::OsString::from))
        .collect();
    let parsed = raw
        .and_then(|list| cli::parse_wrap_args(list.into_iter()))
        .ok_or("agent flow-wrap arguments")?;

    if parsed.state != state {
        return Err("agent --state-dir");
    }

    Ok(match parsed.target {
        Some(target) => RoutineTarget::Target(target),
        None => RoutineTarget::Raw,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_routine_target_uses_flow_wraps_exact_agent_and_profile_grammar() {
        let state = Path::new("/s");
        let agent_args = json!([
            "--state-dir",
            "/s",
            "--time-limit-secs",
            "60",
            "--agent",
            "claude",
            "--",
            "claude",
            "--agent",
            "pi"
        ]);

        assert_eq!(
            routine_target(agent_args.as_array().unwrap(), state),
            Ok(RoutineTarget::Target(cli::WrapTarget::Agent(
                cli::Agent::Claude
            )))
        );

        let profile_args = json!([
            "--state-dir",
            "/s",
            "--time-limit-secs",
            "60",
            "--profile",
            "build",
            "--",
            "run"
        ]);

        assert_eq!(
            routine_target(profile_args.as_array().unwrap(), state),
            Ok(RoutineTarget::Target(cli::WrapTarget::Profile(
                "build".into()
            )))
        );

        let mixed_args = json!([
            "--state-dir",
            "/s",
            "--time-limit-secs",
            "60",
            "--agent",
            "claude",
            "--profile",
            "build",
            "--",
            "run"
        ]);

        assert_eq!(
            routine_target(mixed_args.as_array().unwrap(), state),
            Err("agent flow-wrap arguments")
        );

        let other_state = json!([
            "--state-dir",
            "/other",
            "--time-limit-secs",
            "60",
            "--",
            "/usr/bin/true"
        ]);
        assert_eq!(
            routine_target(other_state.as_array().unwrap(), state),
            Err("agent --state-dir")
        );
    }
}
