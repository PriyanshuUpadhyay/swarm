//! `swarm task land | drop [<branch>] [--force] | list | sweep [--apply]`: a chat's own worktree, which the
//! app made when the chat opened, landed by the swarm server.

use super::*;
use std::time::{Duration, Instant};

/// A Claude shell call stops at 2 minutes, so land waits less, and running it again keeps waiting.
const LAND_WAIT: Duration = Duration::from_secs(100);

pub(crate) fn task(command: TaskCommand) -> CliResult {
    let root = swarm::paths::root_dir()?;
    let cwd = env::current_dir()?;
    let value = match command {
        TaskCommand::Sweep { apply } => {
            let min_age = env::var("SWARM_TEST_SWEEP_MIN_AGE_SECONDS")
                .ok()
                .filter(|_| cfg!(debug_assertions))
                .and_then(|value| value.parse().ok())
                .unwrap_or(3600);
            let report = swarm::task::sweep(&root, &cwd, apply, Duration::from_secs(min_age))?;
            print_json(&report)?;
            if report
                .worktrees
                .iter()
                .any(|entry| entry.verdict == "error")
            {
                return Err("swarm: some worktrees or task records could not be removed".into());
            }
            return Ok(());
        }
        TaskCommand::Land { merge, name, .. } => {
            let name = name.as_deref();
            let (request, branch) = if !merge {
                swarm::task::request_pull_request(&root, &cwd, name)?
            } else {
                swarm::task::request_landing(&root, &cwd, name)?
            };
            let deadline = Instant::now() + LAND_WAIT;
            loop {
                if let Some(answer) = swarm::task::take_result(&request) {
                    if answer["ok"] != true {
                        return Err(format!(
                            "swarm: landing failed: {}",
                            answer["error"].as_str().unwrap_or_default()
                        )
                        .into());
                    }
                    break answer;
                }
                if Instant::now() >= deadline {
                    let why = if request.exists() {
                        "no swarm server took the request; open the Swarm app, then run"
                    } else {
                        "swarm is still landing it; to keep waiting, run"
                    };
                    // With the name, the command works again after the worktree is gone.
                    return Err(format!(
                        "swarm: {why} `swarm task land {}{}` again",
                        branch,
                        if !merge { "" } else { " --merge" }
                    )
                    .into());
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        TaskCommand::Drop { name, force } => {
            let name = name.as_deref();
            if force && swarm::task::agent_shell() {
                return Err(format!(
                    "swarm: `--force` is the owner's command, and an agent cannot run it; ask the owner to run `swarm task drop{} --force` in their own terminal",
                    name.map(|name| format!(" {name}")).unwrap_or_default()
                )
                .into());
            }
            let task = swarm::task::drop(&root, &swarm::task::wt_program(), &cwd, name, force)?;
            serde_json::json!({"dropped": task.branch, "path": task.path})
        }
        TaskCommand::List => {
            let repo = swarm::task::hub(&cwd)
                .ok_or("swarm: this folder is not in a worktree hub")?
                .common
                .to_string_lossy()
                .into_owned();
            let tasks: Vec<_> = swarm::task::records(&root)
                .into_iter()
                .filter(|task| task.repo == repo)
                .collect();
            serde_json::json!({"tasks": tasks})
        }
    };
    print_json(&value)
}
