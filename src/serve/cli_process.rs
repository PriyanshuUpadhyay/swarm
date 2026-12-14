//! Server cli process.

use super::*;

pub(super) const LAUNCH_TIMEOUT: Duration = Duration::from_secs(60);

pub(super) async fn run_cli(
    app: &Server,
    call: CliCall,
    text: Option<String>,
) -> Result<String, ApiError> {
    let timeout = if call.args.first().is_some_and(|arg| arg == "launch") {
        LAUNCH_TIMEOUT
    } else {
        Duration::from_secs(20)
    };
    run_cli_with_timeout(app, call, text, timeout).await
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
    run_cli_in_cwd(app, call, text, timeout)
        .await
        .map_err(|failure| match failure {
            CliFailure::Failed(err) | CliFailure::Uncertain(err) => err,
        })
}

pub(super) enum CliFailure {
    Failed(ApiError),
    // The CLI may have opened a detached pane before the server lost its result.
    Uncertain(ApiError),
}

pub(super) async fn run_cli_in_cwd(
    app: &Server,
    call: CliCall,
    text: Option<String>,
    timeout: Duration,
) -> Result<String, CliFailure> {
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

    let mut child = command
        .spawn()
        .map_err(|err| CliFailure::Failed(err.into()))?;
    let mut group = ActionProcessGroup(Some(child.id().expect("running child") as i32));
    let result = tokio::time::timeout(timeout, async {
        let mut stdin = child.stdin.take().expect("piped stdin");
        if let Some(text) = text {
            stdin.write_all(text.as_bytes()).await?;
        }
        drop(stdin);
        child.wait_with_output().await
    })
    .await;

    let output = match result {
        Ok(Ok(output)) => output,
        Ok(Err(err)) => {
            return Err(CliFailure::Uncertain(err.into()));
        }
        Err(_) => {
            return Err(CliFailure::Uncertain(error(
                StatusCode::GATEWAY_TIMEOUT,
                "swarm action timed out",
            )));
        }
    };

    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    if !output.status.success() {
        let message = failure_text(&output);
        let err = error(
            StatusCode::CONFLICT,
            if message.is_empty() {
                "swarm action failed"
            } else {
                &message
            },
        );

        return Err(if output.status.code().is_some() {
            CliFailure::Failed(err)
        } else {
            CliFailure::Uncertain(err)
        });
    }

    // Launch can create a detached pane. Only failed or cancelled calls stop their process group.
    group.0 = None;
    Ok(stdout)
}

pub(super) struct ActionProcessGroup(pub(super) Option<i32>);

impl Drop for ActionProcessGroup {
    fn drop(&mut self) {
        if let Some(group) = self.0 {
            swarm::process::kill_group(group);
        }
    }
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
