//! `swarm task land | drop [<branch>] [--force] | list | sweep [--apply]`, each with `[--json]`: a
//! chat's own worktree, which the app made when the chat opened, landed by the swarm server. Each
//! verb prints text for a person, and its JSON with `--json`.

use super::*;
use std::time::{Duration, Instant};

const TASK_USAGE: &str = "usage: swarm task (land [<name>] [--merge] | drop [<name>] [--force] | list | sweep [--apply]) [--json]";
/// A Claude shell call stops at 2 minutes, so land waits less, and running it again keeps waiting.
const LAND_WAIT: Duration = Duration::from_secs(100);

pub(crate) fn task(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let root = swarm::paths::root_dir()?;
    let cwd = env::current_dir()?;
    let json = match args.iter().filter(|arg| *arg == "--json").count() {
        0 => false,
        1 => true,
        _ => return Err(TASK_USAGE.into()),
    };
    let args: Vec<String> = args
        .iter()
        .filter(|arg| *arg != "--json")
        .cloned()
        .collect();
    if let [verb, flags @ ..] = args.as_slice()
        && verb == "sweep"
    {
        let apply = match flags {
            [] => false,
            [flag] if flag == "--apply" => true,
            _ => return Err(TASK_USAGE.into()),
        };
        let min_age = env::var("SWARM_TEST_SWEEP_MIN_AGE_SECONDS")
            .ok()
            .filter(|_| cfg!(debug_assertions))
            .and_then(|value| value.parse().ok())
            .unwrap_or(3600);
        let report = swarm::task::sweep(&root, &cwd, apply, Duration::from_secs(min_age))?;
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
    let wt = swarm::task::wt_program();
    let (value, text) = match args.as_slice() {
        [verb, rest @ ..] if verb == "land" => {
            let flag_count = |flag: &str| rest.iter().filter(|arg| arg.as_str() == flag).count();
            let merge = flag_count("--merge") > 0;
            // A pull request is the default, so `--pr` only names it.
            let pr = !merge;
            let names: Vec<_> = rest
                .iter()
                .filter(|arg| !matches!(arg.as_str(), "--pr" | "--merge"))
                .collect();
            if names.len() > 1
                || names.first().is_some_and(|name| name.starts_with('-'))
                || flag_count("--pr") > 1
                || flag_count("--merge") > 1
                || (merge && flag_count("--pr") > 0)
            {
                return Err(TASK_USAGE.into());
            }
            let name = names.first().map(|name| name.as_str());
            let (request, branch) = if pr {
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
                    let text = format!(
                        "{}\n\nNext: {}\n",
                        answer["output"].as_str().unwrap_or_default(),
                        answer["next"].as_str().unwrap_or_default()
                    );
                    break (answer, text);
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
                        if pr { "" } else { " --merge" }
                    )
                    .into());
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        }
        [verb, rest @ ..] if verb == "drop" => {
            let force = rest.iter().any(|arg| arg == "--force");
            let names: Vec<_> = rest.iter().filter(|arg| *arg != "--force").collect();
            if names.len() > 1
                || names.first().is_some_and(|name| name.starts_with('-'))
                || rest.len() > names.len() + 1
            {
                return Err(TASK_USAGE.into());
            }
            let name = names.first().map(|name| name.as_str());
            if force && swarm::task::agent_shell() {
                return Err(format!(
                    "swarm: `--force` is the owner's command, and an agent cannot run it; ask the owner to run `swarm task drop{} --force` in their own terminal",
                    name.map(|name| format!(" {name}")).unwrap_or_default()
                )
                .into());
            }
            let task = swarm::task::drop(&root, &wt, &cwd, name, force)?;
            let text = format!(
                "Dropped {}; removed {}\n",
                task.branch,
                home_short(&task.path)
            );
            (
                serde_json::json!({"dropped": task.branch, "path": task.path}),
                text,
            )
        }
        [verb] if verb == "list" => {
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
            (serde_json::json!({"tasks": tasks}), text)
        }
        _ => return Err(TASK_USAGE.into()),
    };
    if json {
        print_json(&value)
    } else {
        print!("{text}");
        Ok(())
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
