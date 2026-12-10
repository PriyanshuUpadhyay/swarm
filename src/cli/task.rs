//! `swarm task land | drop [<branch>] [--force] | list | sweep [--apply]`, each with `[--json]`: a
//! chat's own worktree, which the app made when the chat opened, landed by the swarm server. Each
//! verb prints text for a person, and its JSON with `--json`.

use super::*;
use std::time::{Duration, Instant};

/// A Claude shell call stops at 2 minutes, so queued task requests wait less, and running them
/// again keeps waiting.
const TASK_WAIT: Duration = Duration::from_secs(100);

#[derive(Clone, Copy)]
enum TaskOp {
    Land,
    Drop,
}

#[derive(Clone, Copy)]
enum WaitState {
    Busy,
    Unclaimed,
    InProgress,
}

impl TaskOp {
    fn failed_label(self) -> &'static str {
        match self {
            Self::Land => "landing",
            Self::Drop => "drop",
        }
    }

    fn waiting_message(self, state: WaitState) -> &'static str {
        match (self, state) {
            (_, WaitState::Busy) => {
                "the swarm server is busy with another task; wait a moment, then run"
            }

            (Self::Land, WaitState::Unclaimed) => {
                "no swarm server took the request; open the Swarm app, then run"
            }
            (Self::Drop, WaitState::Unclaimed) => {
                "no swarm server took the request; open or restart the Swarm app, then run"
            }

            (Self::Land, WaitState::InProgress) => {
                "swarm is still landing it; to keep waiting, run"
            }
            (Self::Drop, WaitState::InProgress) => {
                "swarm is still dropping it; to keep waiting, run"
            }
        }
    }

    fn retry_suffix(self, state: WaitState) -> &'static str {
        match (self, state) {
            (Self::Drop, WaitState::InProgress) => "from another folder of the hub",
            (Self::Drop, WaitState::Busy | WaitState::Unclaimed)
            | (Self::Land, WaitState::Busy | WaitState::Unclaimed | WaitState::InProgress) => {
                "again"
            }
        }
    }
}

pub(crate) fn task(command: TaskCommand) -> CliResult {
    let root = swarm::paths::root_dir()?;
    let cwd = env::current_dir()?;
    let (json, value, text) = match command {
        TaskCommand::Sweep { apply, json } => {
            let report = swarm::task::sweep(&root, &cwd, apply, Duration::from_secs(3600))?;
            if json {
                print_json(&report)?;
            } else {
                print!("{}", sweep_text(&report, apply));
            }
            if report
                .worktrees
                .iter()
                .any(|entry| entry.verdict == "error")
            {
                return Err("swarm: some worktrees or task records could not be removed".into());
            }
            return Ok(());
        }
        TaskCommand::Land {
            merge,
            name,
            skip_review,
            json,
            ..
        } => {
            let name = name.as_deref();
            let skip_review = skip_review.as_deref();

            if skip_review.is_some() && swarm::task::agent_shell() {
                return Err(format!(
                    "swarm: `--skip-review` is the owner's override, and an agent cannot run it; run review_check on $(git merge-base <default> HEAD)..HEAD, or ask the owner to run `swarm task land{}{} --skip-review \"<reason>\"` in their own terminal",
                    name.map(|name| format!(" {name}")).unwrap_or_default(),
                    if merge { " --merge" } else { "" }
                )
                .into());
            }

            let (request, branch) = if !merge {
                swarm::task::request_pull_request(&root, &cwd, name, skip_review)?
            } else {
                swarm::task::request_landing(&root, &cwd, name, skip_review)?
            };

            let skip_flag = skip_review
                .map(|reason| {
                    format!(
                        " --skip-review {}",
                        swarm::adapter::shell_line(&[reason.trim().to_owned()])
                    )
                })
                .unwrap_or_default();

            // With the name, the command works again after the worktree is gone.
            let retry = format!(
                "swarm task land {branch}{}{skip_flag}",
                if !merge { "" } else { " --merge" }
            );

            let answer = wait_for_result(&root, &request, TaskOp::Land, &retry, TASK_WAIT)?;

            let text = format!(
                "{}\n\nNext: {}\n",
                answer["output"].as_str().unwrap_or_default(),
                answer["next"].as_str().unwrap_or_default()
            );
            (json, answer, text)
        }

        TaskCommand::Drop { name, force, json } => {
            let name = name.as_deref();
            if force && swarm::task::agent_shell() {
                return Err(format!(
                    "swarm: `--force` is the owner's command, and an agent cannot run it; ask the owner to run `swarm task drop{} --force` in their own terminal",
                    name.map(|name| format!(" {name}")).unwrap_or_default()
                )
                .into());
            }

            let (branch, path) = if swarm::task::agent_shell() {
                // Agent sandboxes can deny deleting the worktree folder under `wt/`, so route
                // agent drops through the unsandboxed server queue just like `swarm task land`.
                let session = env::var("SWARM_SESSION_ID").ok();
                let (request, branch) =
                    swarm::task::request_drop(&root, &cwd, name, session.as_deref())?;

                let answer = wait_for_result(
                    &root,
                    &request,
                    TaskOp::Drop,
                    &format!("swarm task drop {branch}"),
                    TASK_WAIT,
                )?;

                let dropped = answer["dropped"].as_str().unwrap_or(&branch).to_owned();
                let path = answer["path"].as_str().unwrap_or_default().to_owned();
                (dropped, path)
            } else {
                let task = swarm::task::drop(&root, &swarm::task::wt_program(), &cwd, name, force)?;
                (task.branch, task.path)
            };

            let text = format!("Dropped {branch}; removed {}\n", home_short(&path));
            (
                json,
                serde_json::json!({"dropped": branch, "path": path}),
                text,
            )
        }
        TaskCommand::List { json } => {
            let repo = swarm::task::hub(&cwd)
                .ok_or("swarm: this folder is not in a worktree hub")?
                .common
                .to_string_lossy()
                .into_owned();
            let mut tasks: Vec<_> = swarm::task::records(&root)
                .into_iter()
                .filter(|task| task.repo == repo)
                .collect();
            tasks.sort_by(|a, b| a.branch.cmp(&b.branch));
            let text = task_list_text(&tasks);
            (json, serde_json::json!({"tasks": tasks}), text)
        }
    };
    if json {
        print_json(&value)
    } else {
        print!("{text}");
        Ok(())
    }
}

/// Waits for `swarm serve` to answer one queued request file, up to `wait`.
fn wait_for_result(
    root: &std::path::Path,
    request: &std::path::Path,
    op: TaskOp,
    retry: &str,
    wait: Duration,
) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    let deadline = Instant::now() + wait;
    loop {
        if let Some(answer) = swarm::task::take_result(request) {
            if answer["ok"] != true {
                return Err(format!(
                    "swarm: {} failed: {}",
                    op.failed_label(),
                    answer["error"].as_str().unwrap_or_default()
                )
                .into());
            }
            return Ok(answer);
        }

        if Instant::now() >= deadline {
            let state = if !request.exists() {
                WaitState::InProgress
            } else if swarm::task::server_busy(root) {
                WaitState::Busy
            } else {
                WaitState::Unclaimed
            };
            let why = op.waiting_message(state);
            let suffix = op.retry_suffix(state);
            return Err(format!("swarm: {why} `{retry}` {suffix}").into());
        }

        std::thread::sleep(Duration::from_millis(500));
    }
}

/// One line per task, sorted by branch: branch, folder, and how long ago it started.
fn task_list_text(tasks: &[swarm::task::Task]) -> String {
    if tasks.is_empty() {
        return "No tasks in this hub.\n".into();
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|now| now.as_secs())
        .unwrap_or_default();
    let width = tasks
        .iter()
        .map(|task| task.branch.len())
        .max()
        .unwrap_or(0);
    let mut out = format!("{}:\n", count_of(tasks.len(), "task"));
    for task in tasks {
        let age = now.saturating_sub(task.created_unix_s);
        let age = match age {
            0..60 => "just now".to_owned(),
            60..3600 => format!("{} ago", count_of((age / 60) as usize, "minute")),
            3600..86400 => format!("{} ago", count_of((age / 3600) as usize, "hour")),
            _ => format!("{} ago", count_of((age / 86400) as usize, "day")),
        };
        out.push_str(&format!(
            "  {:<width$}  {}  started {age}\n",
            task.branch,
            home_short(&task.path)
        ));
    }
    out
}

/// `path` with the home folder written as `~`.
fn home_short(path: &str) -> String {
    match env::var("HOME").ok().and_then(|home| {
        std::path::Path::new(path)
            .strip_prefix(home)
            .ok()
            .map(|rest| std::path::Path::new("~").join(rest))
    }) {
        Some(short) => short.display().to_string(),
        None => path.to_owned(),
    }
}

fn count_of(n: usize, noun: &str) -> String {
    format!("{n} {noun}{}", if n == 1 { "" } else { "s" })
}

/// The sweep report for a person: removals first, then failures, then kept worktrees grouped by
/// reason. Paths show relative to the folder that holds them all.
fn sweep_text(report: &swarm::task::SweepReport, apply: bool) -> String {
    use std::fmt::Write;
    let entries = &report.worktrees;
    let Some(first) = entries.first() else {
        return "No worktrees found.\n".into();
    };
    let mut base = std::path::Path::new(&first.path)
        .parent()
        .unwrap_or(std::path::Path::new("/"));
    while !entries
        .iter()
        .all(|e| std::path::Path::new(&e.path).starts_with(base))
    {
        base = base.parent().unwrap_or(std::path::Path::new("/"));
    }
    let shown_base = home_short(&base.to_string_lossy());
    // The folder name, and the branch only when the folder does not already say it.
    let name = |e: &swarm::task::SweepEntry| {
        let folder = std::path::Path::new(&e.path)
            .strip_prefix(base)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| e.path.clone());
        match e.branch.as_deref() {
            None => format!("{folder}  (detached HEAD)"),
            Some(branch) if branch.rsplit('/').next() == Some(folder.as_str()) => folder,
            Some(branch) => format!("{folder}  (branch {branch})"),
        }
    };
    let pick =
        |verdict: &str| -> Vec<_> { entries.iter().filter(|e| e.verdict == verdict).collect() };
    let (removed, failed, kept) = (pick("remove"), pick("error"), pick("keep"));
    let mut out = format!("Worktrees in {shown_base}\n");
    if !removed.is_empty() {
        let verb = if apply { "Removed" } else { "Would remove" };
        let _ = writeln!(out, "\n{verb} {} (branches stay):", removed.len());
        for e in &removed {
            let ignored = e.ignored_files.unwrap_or_default();
            let _ = writeln!(
                out,
                "  {}\n      {}; {} {} with it",
                name(e),
                e.reason,
                count_of(ignored, "ignored file"),
                if apply { "went" } else { "goes" }
            );
        }
    }
    if !failed.is_empty() {
        let _ = writeln!(out, "\nFailed {}:", failed.len());
        for e in &failed {
            let _ = writeln!(out, "  {}\n      {}", name(e), e.reason);
        }
    }
    if !kept.is_empty() {
        let verb = if apply { "Kept" } else { "Would keep" };
        let _ = writeln!(out, "\n{verb} {}:", kept.len());
        let mut reasons: Vec<(&str, Vec<_>)> = Vec::new();
        for e in &kept {
            match reasons.iter_mut().find(|(reason, _)| *reason == e.reason) {
                Some((_, group)) => group.push(*e),
                None => reasons.push((&e.reason, vec![*e])),
            }
        }
        reasons.sort_by_key(|(_, group)| std::cmp::Reverse(group.len()));
        for (reason, group) in reasons {
            let _ = writeln!(out, "  {reason} ({}):", group.len());
            for e in group {
                let _ = writeln!(out, "    {}", name(e));
            }
        }
    }
    if !apply && !removed.is_empty() {
        let _ = writeln!(out, "\nRun `swarm task sweep --apply` to remove them.");
    }
    if removed.is_empty() && failed.is_empty() {
        let _ = writeln!(out, "\nNothing to remove.");
    }
    out
}
