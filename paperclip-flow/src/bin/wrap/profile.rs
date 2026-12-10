//! `--profile <name>`: resolve a Swarm role runner outside the box into `(Agent, Vec<OsString>)`.

use super::{boundary::Agent, commands::Refusal, login::PICK_TIMEOUT};
use paperclip_flow::{
    group,
    needs::NO_ACCOUNT,
    profile::{MAX_ROLES, ProfileRunners, ResolvedRunner, parse_runner, runners_in_roles},
};
use std::{
    ffi::{OsStr, OsString},
    process::Command,
    time::Instant,
};

const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];
const SWARM: &str = "swarm";

/// Resolve `profile` through `swarm roles get`, falling back to `swarm roles --json` when `swarm`
/// picks a provider that flow-wrap cannot box yet (such as `agy`).
pub(super) fn resolve(
    profile: &str,
    prompt: &OsStr,
    stopped: &dyn Fn() -> bool,
) -> Result<(Agent, Vec<OsString>), Refusal> {
    let deadline = Instant::now() + PICK_TIMEOUT;
    let picked =
        swarm_json(&["roles", "get", "--", profile], deadline, stopped).ok_or_else(|| {
            (
                NO_ACCOUNT,
                format!("profile {profile} could not be resolved").into(),
            )
        })?;

    if let Some(resolved) = parse_runner(&picked) {
        return Ok(build_command(profile, resolved, prompt));
    }

    let all = swarm_json(&["roles", "--json"], deadline, stopped).ok_or_else(|| {
        (
            NO_ACCOUNT,
            format!("profile {profile} could not be resolved").into(),
        )
    })?;

    match runners_in_roles(&all, profile) {
        ProfileRunners::Found(runners) => match runners.into_iter().next() {
            Some(first) => Ok(build_command(profile, first, prompt)),
            None => Err((
                NO_ACCOUNT,
                format!("profile {profile} has no runner supported by flow-wrap").into(),
            )),
        },

        ProfileRunners::Unsupported => Err((
            NO_ACCOUNT,
            format!("profile {profile} has no runner supported by flow-wrap").into(),
        )),
        ProfileRunners::Missing => Err((
            NO_ACCOUNT,
            format!("profile {profile} is not defined in swarm roles").into(),
        )),
        ProfileRunners::Invalid => Err((
            NO_ACCOUNT,
            format!("profile {profile} could not be resolved").into(),
        )),
    }
}

fn swarm_json(
    args: &[&str],
    deadline: Instant,
    stopped: &dyn Fn() -> bool,
) -> Option<serde_json::Value> {
    let mut cmd = Command::new(SWARM);
    cmd.args(args);
    group::json_output_until_stopped(&mut cmd, deadline, MAX_ROLES, stopped)
}

fn build_command(
    profile: &str,
    resolved: ResolvedRunner,
    prompt: &OsStr,
) -> (Agent, Vec<OsString>) {
    let command = translate_runner(&resolved, prompt);
    let effort = if resolved.effort.is_empty() {
        "default"
    } else {
        &resolved.effort
    };

    eprintln!(
        "flow-wrap: profile {profile} -> {} ({}, {effort})",
        resolved.agent.name(),
        resolved.model
    );
    (resolved.agent, command)
}

fn translate_runner(resolved: &ResolvedRunner, prompt: &OsStr) -> Vec<OsString> {
    let (model, effort) = (&resolved.model, &resolved.effort);
    match resolved.agent {
        Agent::Claude => claude_command(model, effort, prompt),
        Agent::Codex => codex_command(model, effort, prompt),
        Agent::Pi => pi_command(model, effort, prompt),
    }
}

fn claude_command(model: &str, effort: &str, prompt: &OsStr) -> Vec<OsString> {
    let mut cmd: Vec<OsString> = vec![
        "claude".into(),
        "-p".into(),
        prompt.into(),
        "--output-format".into(),
        "stream-json".into(),
        "--verbose".into(),
        "--dangerously-skip-permissions".into(),
    ];
    if !model.is_empty() && model != "default" {
        cmd.extend(["--model".into(), model.into()]);
    }
    if CLAUDE_EFFORTS.contains(&effort) {
        cmd.extend(["--effort".into(), effort.into()]);
    }
    cmd
}

fn codex_command(model: &str, effort: &str, prompt: &OsStr) -> Vec<OsString> {
    let mut cmd: Vec<OsString> = vec![
        "codex".into(),
        "exec".into(),
        "--json".into(),
        "--dangerously-bypass-approvals-and-sandbox".into(),
    ];
    if !model.is_empty() && model != "default" {
        cmd.extend(["-m".into(), model.into()]);
    }
    if !effort.is_empty()
        && effort
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')
    {
        cmd.extend([
            "-c".into(),
            format!("model_reasoning_effort=\"{effort}\"").into(),
        ]);
    }
    // Prompt stays last so `switch::next_command` can splice `resume <thread>` before it.
    cmd.push(prompt.into());
    cmd
}

fn pi_command(model: &str, effort: &str, prompt: &OsStr) -> Vec<OsString> {
    let mut cmd: Vec<OsString> = vec!["pi".into(), "--model".into(), model.into()];
    if !effort.is_empty() {
        cmd.extend(["--thinking".into(), effort.into()]);
    }
    cmd.extend(["--no-session".into(), "-p".into(), prompt.into()]);
    cmd
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn strings(argv: Vec<OsString>) -> Vec<String> {
        argv.into_iter()
            .map(|arg| arg.into_string().unwrap())
            .collect()
    }

    fn run_case(
        provider: &str,
        model: &str,
        effort: &str,
        prompt: &str,
    ) -> Option<(Agent, Vec<OsString>)> {
        let resolved = parse_runner(&json!({
            "provider": provider,
            "model": model,
            "effort": effort,
        }))?;
        Some((
            resolved.agent,
            translate_runner(&resolved, OsStr::new(prompt)),
        ))
    }

    #[test]
    fn translates_claude_bridge_to_native_claude_and_drops_unsupported_effort() {
        let (agent, cmd) =
            run_case("pi", "claude-bridge/claude-opus-5-5", "minimal", "hi").unwrap();
        assert!(agent == Agent::Claude);
        assert_eq!(
            strings(cmd),
            vec![
                "claude",
                "-p",
                "hi",
                "--output-format",
                "stream-json",
                "--verbose",
                "--dangerously-skip-permissions",
                "--model",
                "claude-opus-5-5",
            ]
        );
    }

    #[test]
    fn codex_keeps_prompt_last_and_skips_unsafe_effort() {
        let (agent, cmd) = run_case("codex", "default", "high\"injected", "go").unwrap();
        assert!(agent == Agent::Codex);
        assert_eq!(
            strings(cmd),
            vec![
                "codex",
                "exec",
                "--json",
                "--dangerously-bypass-approvals-and-sandbox",
                "go",
            ]
        );
    }
}
