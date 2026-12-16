// Host detection, session contracts, and provider hook output.

use std::io::Write;

use super::{APP_CONTEXT, APP_WORKER_CONTEXT};

/// The adapter every pane verb uses: the explicit name, or the owner's tmux.
pub fn adapter(env: impl Fn(&str) -> Option<String>) -> String {
    env("SWARM_ADAPTER").unwrap_or_else(|| "tmux".into())
}

/// The contract for this session, or None outside the app's host. `env` reads one variable.
pub fn context(provider: &str, env: impl Fn(&str) -> Option<String>) -> Option<String> {
    let set = |name: &str| env(name).is_some_and(|value| !value.is_empty());
    let is_seat = is_worker(&env);
    if env("SWARM_ADAPTER").as_deref() != Some("tmux-swarm")
        || !set("SWARM_SESSION_ID")
        || !(set("TMUX_PANE") || set("SWARM_PTY_PANE"))
    {
        return (provider == "pi").then(|| runtime_context(provider, is_seat));
    }
    let mut context = if is_seat {
        APP_WORKER_CONTEXT
    } else {
        APP_CONTEXT
    }
    .to_string();
    // `SWARM_ROLE` is no pane variable: the caller reads it from the store.
    if let Some(agent) =
        env("SWARM_AGENT_ID").filter(|agent| !agent.is_empty() && agent != "orchestrator")
        && let Some(session) = env("SWARM_SESSION_ID").filter(|session| !session.is_empty())
    {
        let role = env("SWARM_ROLE")
            .map(|role| format!(" with role `{role}`"))
            .unwrap_or_default();
        context.push_str(&format!("\n\n[swarm-seat]\nYou are seat `{agent}`{role} in swarm session `{session}`. Your chair is `orchestrator`.\nSend your final result to the chair with `swarm finish`, and a question with `swarm send orchestrator <kind>`, as the swarm-voice skill says."));
    }
    if provider == "pi" || (!is_seat && matches!(provider, "claude" | "codex" | "agy")) {
        context.push_str("\n\n");
        context.push_str(&runtime_context(provider, is_seat));
    }
    Some(context)
}

fn runtime_context(provider: &str, is_seat: bool) -> String {
    let mut context = format!("[agent-runtime: {provider}]");
    if !is_seat {
        context.push_str(&format!("\nBefore a task step that requests workers, load `~/.swarm/kit/blocks/run-workers/SKILL.md` and follow its `{provider}` runtime line.\nThe active agent-host contract owns worker lifecycle and visibility."));
    }
    context
}

/// True in a pane an orchestrator spawned: `swarm launch` names every child but the orchestrator.
pub fn is_worker(env: impl Fn(&str) -> Option<String>) -> bool {
    env("SWARM_PI_NATIVE_CHILD").is_some()
        || env("SWARM_AGENT_ID").is_some_and(|agent| agent != "orchestrator")
}

/// True when Pi started this process. Pi's Claude bridge runs Claude Code as Pi's child, so its
/// hooks fire in Pi turns, where Pi's launch already gave the context and Pi runs every tool.
pub fn run_by_pi(env: impl Fn(&str) -> Option<String>) -> bool {
    env("PI_CODING_AGENT").is_some_and(|value| !value.is_empty())
}

/// True when AGY invoked `host-context` from `PreInvocation` (whose payload carries
/// `invocationNum`) instead of `SessionStart`.
pub fn is_agy_pre_invocation(payload: &str) -> bool {
    serde_json::from_str::<serde_json::Value>(payload)
        .ok()
        .is_some_and(|value| value.get("invocationNum").is_some())
}

/// The hook output each provider reads. Codex takes only `additionalContext` into the
/// conversation (`systemMessage` goes to the user), and prints `{}` outside a host.
pub fn render(provider: &str, context: Option<&str>) -> String {
    match (provider, context) {
        ("claude", Some(context)) => format!("{context}\n"),
        ("claude", None) => String::new(),
        ("codex", Some(context)) => serde_json::json!({"hookSpecificOutput": {"hookEventName": "SessionStart", "additionalContext": context}}).to_string() + "\n",
        ("codex", None) => "{}\n".into(),
        (_, context) => {
            serde_json::json!({
                "injectSteps": context
                    .map(|context| vec![serde_json::json!({"systemMessage": {"systemMessage": context}})])
                    .unwrap_or_default()
            })
            .to_string()
                + "\n"
        }
    }
}

/// An AGY worker's history goes through the classifier before the session starts. Best effort:
/// a missing classifier or one that outlives six seconds changes nothing. The same deadline
/// covers the write and the wait; there is no separate payload size limit.
pub fn contain_worker_history(provider: &str, payload: &str, home: &str) {
    if provider != "agy" || !is_worker(|name| std::env::var(name).ok()) {
        return;
    }
    let classifier = format!("{home}/.claude/hooks/worker-history-classifier.py");
    classify_history(
        &classifier,
        provider,
        payload,
        std::time::Duration::from_secs(6),
    );
}

fn classify_history(classifier: &str, provider: &str, payload: &str, within: std::time::Duration) {
    let deadline = std::time::Instant::now() + within;
    let poll = std::time::Duration::from_millis(20);
    let Ok((stdin, reader)) = std::os::unix::net::UnixStream::pair() else {
        return;
    };

    let Ok(mut child) = std::process::Command::new(classifier)
        .args(["--provider", provider])
        .stdin(std::os::fd::OwnedFd::from(reader))
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
    else {
        return;
    };
    write_history(stdin, payload.as_bytes(), deadline, poll);

    while matches!(child.try_wait(), Ok(None)) && std::time::Instant::now() < deadline {
        std::thread::sleep(poll.min(deadline.saturating_duration_since(std::time::Instant::now())));
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn write_history(
    mut stdin: std::os::unix::net::UnixStream,
    mut input: &[u8],
    deadline: std::time::Instant,
    poll: std::time::Duration,
) {
    if stdin.set_nonblocking(true).is_err() {
        return;
    }

    while !input.is_empty() && std::time::Instant::now() < deadline {
        match stdin.write(input) {
            Ok(0) => break,
            Ok(written) => input = &input[written..],
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(
                    poll.min(deadline.saturating_duration_since(std::time::Instant::now())),
                );
            }
            Err(_) => break,
        }
    }
}
