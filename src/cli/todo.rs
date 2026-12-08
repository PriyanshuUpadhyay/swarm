//! `swarm todo add --for <you|agents> <text> | done <id> <reason> | list [--json]`: the list of
//! the owner's open asks and the agents' to-dos in `<worktree>/tmp/todo.md` (ADR 0181).

use super::*;
use swarm::todo::{self, Side};

pub(crate) fn todo(command: TodoCommand) -> CliResult {
    run(command).map_err(|error| format!("swarm todo: {error}").into())
}

fn run(command: TodoCommand) -> CliResult {
    let root = todo::root(&env::current_dir()?);
    let by = env::var("SWARM_AGENT_ID").unwrap_or_else(|_| "owner".into());
    match command {
        TodoCommand::Add { side, text } => {
            let side = match side {
                TodoSide::You => Side::You,
                TodoSide::Agents => Side::Agents,
            };
            exclude_tmp(&root)?;
            let id = todo::add(&root, side, &text, &by, &today()?)?;
            println!("#{id}");
        }
        TodoCommand::Done { id, reason } => {
            todo::done(&root, id, &reason, &by, &today()?)?;
            println!("#{id} done");
        }
        TodoCommand::List { json } => {
            let mut items = todo::read(&root)?;
            // Open items first, each side in file order.
            items.sort_by_key(|item| (item.side != Side::You, item.done));
            if json {
                return print_json(&serde_json::json!({ "items": items }));
            }
            print!("{}", list_text(&items, &today()?));
        }
    }
    Ok(())
}

fn list_text(items: &[todo::Item], today: &str) -> String {
    if items.is_empty() {
        return "No to-dos in this worktree.\n".into();
    }
    let mut out = String::new();
    for item in items {
        let side = match item.side {
            Side::You => "you",
            Side::Agents => "agents",
        };
        let age = todo::days_between(&item.date, today)
            .map(|days| format!("{days}d"))
            .unwrap_or_else(|| item.date.clone());
        let state = if item.done { "done" } else { "open" };
        out.push_str(&format!(
            "#{} [{side}, {state}] {} ({}, {age})",
            item.id, item.text, item.by
        ));
        if let Some(reason) = &item.reason {
            out.push_str(&format!(": {reason}"));
        }
        out.push('\n');
    }
    out
}

/// The local date, as `swarm pages` reads it.
fn today() -> CliResult<String> {
    let output = std::process::Command::new("date")
        .arg("+%Y-%m-%d")
        .output()?;
    if !output.status.success() {
        return Err("could not read today's local date".into());
    }
    Ok(String::from_utf8(output.stdout)?.trim().to_owned())
}

/// Keep `tmp/` out of git status, as the kit's run-folder rule does with `.git/info/exclude`.
/// Without it, `tmp/todo.md` is an untracked file, and `task drop` and `sweep` refuse the
/// worktree for that reason.
fn exclude_tmp(root: &std::path::Path) -> CliResult {
    let git = |args: &[&str]| {
        std::process::Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
    };
    let Ok(common) = git(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) else {
        return Ok(());
    };
    if !common.status.success() {
        return Ok(());
    }
    if git(&["check-ignore", "-q", "tmp/todo.md"])?
        .status
        .success()
    {
        return Ok(());
    }
    let info = std::path::PathBuf::from(String::from_utf8(common.stdout)?.trim()).join("info");
    std::fs::create_dir_all(&info)?;
    let exclude = info.join("exclude");
    let text = std::fs::read_to_string(&exclude).unwrap_or_default();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&exclude)?;
    let newline = if text.is_empty() || text.ends_with('\n') {
        ""
    } else {
        "\n"
    };
    std::io::Write::write_all(&mut file, format!("{newline}/tmp/\n").as_bytes())?;
    Ok(())
}
