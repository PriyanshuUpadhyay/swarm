//! `--profile <name>`: resolve a Swarm role runner outside the box into `(Agent, Vec<OsString>)`.

use super::{boundary::Agent, commands::Refusal, login::PICK_TIMEOUT};
use paperclip_flow::{group, needs::NO_ACCOUNT};
use serde_json::Value;
use std::{
    ffi::{OsStr, OsString},
    process::Command,
    time::Instant,
};

const MAX_ROLES: u64 = 256 * 1024;
const CLAUDE_BRIDGE: &str = "claude-bridge/";
const CLAUDE_EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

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

    if let Some((agent, command, model, effort)) = translate_value(&picked, prompt) {
        log_pick(profile, agent, model, effort);
        return Ok((agent, command));
    }

    let all = swarm_json(&["roles", "--json"], deadline, stopped).ok_or_else(|| {
        (
            NO_ACCOUNT,
            format!("profile {profile} has no runner supported by flow-wrap").into(),
        )
    })?;
    let runners = all["profiles"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|entry| entry["name"].as_str() == Some(profile))
        .and_then(|entry| entry["runners"].as_array());

    for runner in runners.into_iter().flatten() {
        if let Some((agent, command, model, effort)) = translate_value(runner, prompt) {
            log_pick(profile, agent, model, effort);
            return Ok((agent, command));
        }
    }

    Err((
        NO_ACCOUNT,
        format!("profile {profile} has no runner supported by flow-wrap").into(),
    ))
}

fn swarm_json(args: &[&str], deadline: Instant, stopped: &dyn Fn() -> bool) -> Option<Value> {
    let mut cmd = Command::new("swarm");
    cmd.args(args);
    match group::output_until_stopped(&mut cmd, deadline, MAX_ROLES, stopped) {
        Ok((status, output)) if status.success() => serde_json::from_slice(&output).ok(),
        _ => None,
    }
}

fn log_pick(profile: &str, agent: Agent, model: &str, effort: &str) {
    let effort = if effort.is_empty() { "default" } else { effort };
    eprintln!(
        "flow-wrap: profile {profile} -> {} ({model}, {effort})",
        agent.name()
    );
}

fn translate_value<'a>(
    runner: &'a Value,
    prompt: &OsStr,
) -> Option<(Agent, Vec<OsString>, &'a str, &'a str)> {
    let provider = runner["provider"].as_str()?;
    let model = runner["model"].as_str().unwrap_or_default();
    let effort = runner["effort"].as_str().unwrap_or_default();
    let (agent, command) = translate_runner(provider, model, effort, prompt)?;
    Some((agent, command, model, effort))
}

/// Map a Swarm profile runner into `(Agent, argv)` compatible with `login` and `switch`.
/// `pi` with `claude-bridge/<model>` runs native `claude` so Claude profiles keep their #1 model
/// and multi-account switching inside the box.
fn translate_runner(
    provider: &str,
    model: &str,
    effort: &str,
    prompt: &OsStr,
) -> Option<(Agent, Vec<OsString>)> {
    match provider {
        "claude" => Some((Agent::Claude, claude_command(model, effort, prompt))),
        "codex" => Some((Agent::Codex, codex_command(model, effort, prompt))),
        "pi" => match model.strip_prefix(CLAUDE_BRIDGE) {
            Some(claude_model) if !claude_model.is_empty() => {
                Some((Agent::Claude, claude_command(claude_model, effort, prompt)))
            }
            Some(_) => None,
            None => pi_command(model, effort, prompt).map(|cmd| (Agent::Pi, cmd)),
        },
        _ => None,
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

fn pi_command(model: &str, effort: &str, prompt: &OsStr) -> Option<Vec<OsString>> {
    if model.is_empty() || model == "default" || !model.contains('/') {
        return None;
    }
    let mut cmd: Vec<OsString> = vec!["pi".into(), "--model".into(), model.into()];
    if !effort.is_empty() {
        cmd.extend(["--thinking".into(), effort.into()]);
    }
    cmd.extend(["--no-session".into(), "-p".into(), prompt.into()]);
    Some(cmd)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(argv: Vec<OsString>) -> Vec<String> {
        argv.into_iter()
            .map(|arg| arg.into_string().unwrap())
            .collect()
    }

    #[test]
    fn translates_claude_bridge_to_native_claude_and_drops_unsupported_effort() {
        let (agent, cmd) = translate_runner(
            "pi",
            "claude-bridge/claude-opus-5-5",
            "minimal",
            OsStr::new("hi"),
        )
        .unwrap();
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
        assert!(translate_runner("agy", "gemini-4-neon-high", "high", OsStr::new("hi")).is_none());
        assert!(translate_runner("pi", "default", "high", OsStr::new("hi")).is_none());
        assert!(translate_runner("pi", "claude-bridge/", "high", OsStr::new("hi")).is_none());
    }

    #[test]
    fn codex_keeps_prompt_last_and_skips_unsafe_effort() {
        let (agent, cmd) =
            translate_runner("codex", "default", "high\"injected", OsStr::new("go")).unwrap();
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
