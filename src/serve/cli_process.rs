//! Server cli process.

use super::*;

pub(super) const LAUNCH_TIMEOUT: Duration = Duration::from_secs(60);
pub(super) const ACTION_TIMEOUT: Duration = Duration::from_secs(20);

pub(super) async fn run_cli(
    app: &Server,
    call: CliCall,
    text: Option<String>,
) -> Result<String, ApiError> {
    let timeout = call.timeout();
    run_cli_with_timeout(app, call, text, timeout).await
}

impl CliCall {
    pub(super) fn timeout(&self) -> Duration {
        if self.args.first().is_some_and(|arg| arg == "launch") {
            LAUNCH_TIMEOUT
        } else {
            ACTION_TIMEOUT
        }
    }
}

pub(super) async fn run_cli_with_timeout(
    app: &Server,
    mut call: CliCall,
    text: Option<String>,
    timeout: Duration,
) -> Result<String, ApiError> {
    // A removed worktree still needs close and archive. SWARM_SESSION_ID names the chat.
    if !call.cwd.is_dir() {
        call.cwd = app.root.clone();
    }
    run_cli_in_cwd(app, call, text, timeout).await
}

pub(super) async fn run_cli_in_cwd(
    app: &Server,
    call: CliCall,
    text: Option<String>,
    timeout: Duration,
) -> Result<String, ApiError> {
    use tokio::io::AsyncWriteExt;
    let mut command = tokio::process::Command::new(&app.cli);

    // The app runs every swarm call through here, so this is the one scrub list. It keeps key and
    // answer owner actions even when serve was opened from an agent pane. Identity never comes from the HTTP request.
    for (name, _) in std::env::vars_os() {
        let key = name.to_string_lossy();
        if [
            "CLAUDECODE",
            "CLAUDE_PID",
            "AI_AGENT",
            "SWARM_SESSION_ID",
            "SWARM_AGENT_ID",
            "SWARM_ADAPTER",
            "SWARM_PANE",
            "TMUX_PANE",
            "SWARM_PTY_PANE",
            "SWARM_PTY_HOST",
        ]
        .contains(&key.as_ref())
            || key.starts_with("CLAUDE_CODE_")
        {
            command.env_remove(name);
        }
    }

    command
        .args(&call.args)
        .current_dir(&call.cwd)
        .env("PWD", &call.cwd)
        .env("SWARM_HOME", app.root.parent().expect("swarm home"))
        .env("SWARM_ADAPTER", &call.adapter)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .kill_on_drop(true)
        .process_group(0);

    if let Some(session) = &call.session {
        command
            .env("SWARM_SESSION_ID", session)
            .env("SWARM_AGENT_ID", "orchestrator");
    }

    let mut child = command.spawn()?;
    let mut group = ActionProcessGroup(Some(child.id().expect("running child") as i32));
    let output = tokio::time::timeout(timeout, async {
        let mut stdin = child.stdin.take().expect("piped stdin");
        if let Some(text) = text {
            stdin.write_all(text.as_bytes()).await?;
        }
        drop(stdin);
        child.wait_with_output().await
    })
    .await
    .map_err(|_| error(StatusCode::GATEWAY_TIMEOUT, "swarm action timed out"))??;

    if !output.status.success() {
        return Err(cli_error(&call, &output));
    }

    // Launch can create a detached pane. Only failed or cancelled calls stop their process group.
    group.0 = None;
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

pub(super) struct ActionProcessGroup(pub(super) Option<i32>);

impl Drop for ActionProcessGroup {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            swarm::process::kill_group(group);
        }
    }
}

fn cli_error(call: &CliCall, output: &std::process::Output) -> ApiError {
    let unconfirmed = output.status.code() == Some(crate::SEND_UNCONFIRMED_EXIT)
        && matches!(
            call.args.first().map(String::as_str),
            Some("type" | "answer")
        );

    let message = failure_text(output);
    let message = match (message.is_empty(), unconfirmed) {
        (true, true) => crate::SendUnconfirmed.to_string(),
        (true, false) => "swarm action failed".into(),
        (false, _) => message,
    };
    let mut err = error(StatusCode::CONFLICT, &message);
    if unconfirmed {
        err.body.0["sendUnconfirmed"] = json!(true);
    }
    err
}

/// What a failed exit says: its stderr, else its stdout, trimmed.
pub(super) fn failure_text(output: &std::process::Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let text = if stderr.trim().is_empty() {
        String::from_utf8_lossy(&output.stdout)
    } else {
        stderr
    };
    text.trim().to_string()
}
