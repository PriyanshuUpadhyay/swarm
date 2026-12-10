//! `--profile <name>`: resolve a Swarm role runner outside the box into `(Agent, Vec<OsString>)`.

use super::{boundary::Agent, commands::Refusal, login::PICK_TIMEOUT};
use paperclip_flow::{
    needs::NO_ACCOUNT,
    profile::{
        DEFAULT_MODEL, MAX_ROLES, ProfileLookup, ResolvedRunner, RunnerKind, lookup_in_roles,
        parse_runner, swarm_json,
    },
};
use std::{
    ffi::{OsStr, OsString},
    path::Path,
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
    let swarm = Path::new(SWARM);

    let picked = swarm_json(
        swarm,
        &["roles", "get", "--", profile],
        deadline,
        MAX_ROLES,
        stopped,
    )
    .ok_or_else(|| {
        (
            NO_ACCOUNT,
            format!("profile {profile} could not be resolved").into(),
        )
    })?;

    if let Some(resolved) = parse_runner(&picked) {
        return Ok(build_command(profile, resolved, prompt));
    }

    let all =
        swarm_json(swarm, &["roles", "--json"], deadline, MAX_ROLES, stopped).ok_or_else(|| {
            (
                NO_ACCOUNT,
                format!("profile {profile} has no runner supported by flow-wrap").into(),
            )
        })?;

    match lookup_in_roles(&all, profile) {
        ProfileLookup::Found(resolved) => Ok(build_command(profile, resolved, prompt)),
        ProfileLookup::Unsupported | ProfileLookup::Missing => Err((
            NO_ACCOUNT,
            format!("profile {profile} has no runner supported by flow-wrap").into(),
        )),
    }
}

fn build_command(
    profile: &str,
    resolved: ResolvedRunner,
    prompt: &OsStr,
) -> (Agent, Vec<OsString>) {
    let (agent, command) = translate_runner(&resolved, prompt);
    let effort = if resolved.effort.is_empty() {
        DEFAULT_MODEL
    } else {
        &resolved.effort
    };

    eprintln!(
        "flow-wrap: profile {profile} -> {} ({}, {effort})",
        agent.name(),
        resolved.model
    );
    (agent, command)
}

fn translate_runner(resolved: &ResolvedRunner, prompt: &OsStr) -> (Agent, Vec<OsString>) {
    let (model, effort) = (&resolved.model, &resolved.effort);
    match resolved.kind {
        RunnerKind::Claude => (Agent::Claude, claude_command(model, effort, prompt)),
        RunnerKind::Codex => (Agent::Codex, codex_command(model, effort, prompt)),
        RunnerKind::Pi => (Agent::Pi, pi_command(model, effort, prompt)),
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

    if !model.is_empty() && model != DEFAULT_MODEL {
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

    if !model.is_empty() && model != DEFAULT_MODEL {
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
        Some(translate_runner(&resolved, OsStr::new(prompt)))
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
    fn rejects_agy_and_bare_pi_model_without_provider() {
        assert!(run_case("agy", "gemini-4-neon-high", "high", "hi").is_none());
        assert!(run_case("pi", "default", "high", "hi").is_none());
        assert!(run_case("pi", "claude-bridge/", "high", "hi").is_none());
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
