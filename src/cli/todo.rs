//! `swarm todo add --for <you|agents> <text> | done <id> <reason> | list [--json]`: the list of
//! the owner's open asks and the agents' to-dos in `<worktree>/tmp/todo.md` (ADR 0181).

use super::*;
use std::time::Duration;
use swarm::todo::{self, Side};

pub(crate) fn todo(command: TodoCommand) -> CliResult {
    run(command).map_err(|error| format!("swarm todo: {error}").into())
}

fn run(command: TodoCommand) -> CliResult {
    let root = todo::root(&env::current_dir()?);
    let by = author(env::var("SWARM_AGENT_ID").ok(), swarm::task::agent_shell());

    match command {
        TodoCommand::Add { side, text } => {
            exclude_tmp(&root);
            let id = todo::add(&root, side, &text, &by, &swarm::process::local_date()?)?;
            println!("#{id}");
        }
        TodoCommand::Done { id, reason } => {
            exclude_tmp(&root);
            todo::done(&root, id, &reason, &by, &swarm::process::local_date()?)?;
            println!("#{id} done");
        }
        TodoCommand::List { json } => {
            let mut items = todo::read(&root)?;
            // For you first, then for agents; in each side, open items before done ones.
            items.sort_by_key(|item| (item.side != Side::You, item.done));
            if json {
                return print_json(&serde_json::json!({ "items": items }));
            }
            print!("{}", list_text(&items, &swarm::process::local_date()?));
        }
    }
    Ok(())
}

/// Who the list names: the swarm agent, else `agent` in an agent CLI's shell, else the owner. A
/// panel line "closed by owner" must not come from an agent outside swarm (ADR 0181).
fn author(agent_id: Option<String>, agent_shell: bool) -> String {
    match agent_id {
        Some(id) => id,
        None if agent_shell => "agent".into(),
        None => "owner".into(),
    }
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

/// Keep `tmp/` out of git status, as the kit's run-folder rule does with `.git/info/exclude`.
/// Without it, `tmp/todo.md` is an untracked file, and `task drop` and `sweep` refuse the
/// worktree for that reason. A sandbox may refuse the write to the hub's git folder; the item
/// still goes on the list, and the warning names the effect.
fn exclude_tmp(root: &std::path::Path) {
    if let Err(error) = try_exclude_tmp(root) {
        eprintln!(
            "swarm todo: warning: could not add /tmp/ to git's exclude file ({error}); tmp/ may show in git status and block `swarm task drop`"
        );
    }
}

fn try_exclude_tmp(root: &std::path::Path) -> Result<(), String> {
    let git_timeout = Duration::from_secs(5);
    let Some(common) = swarm::process::git_text(
        root,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        git_timeout,
    ) else {
        // Not a git folder: nothing to keep out of git status.
        return Ok(());
    };
    let list = todo::file(root);
    let ignored = swarm::process::git(root, &["check-ignore", "-q"])
        .arg(&list)
        .status()
        .map_err(|error| error.to_string())?;
    if ignored.success() {
        return Ok(());
    }

    let info = std::path::PathBuf::from(common).join("info");
    std::fs::create_dir_all(&info).map_err(|error| error.to_string())?;
    let exclude = info.join("exclude");
    // Bytes, not text: git allows any bytes in the file, and only its last byte matters here.
    let bytes = match std::fs::read(&exclude) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(error.to_string()),
    };
    let newline = if bytes.is_empty() || bytes.ends_with(b"\n") {
        ""
    } else {
        "\n"
    };
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&exclude)
        .map_err(|error| error.to_string())?;
    std::io::Write::write_all(&mut file, format!("{newline}/tmp/\n").as_bytes())
        .map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::author;

    #[test]
    fn an_agent_shell_outside_swarm_is_not_recorded_as_the_owner() {
        assert_eq!(author(Some("rv-1".into()), true), "rv-1");
        assert_eq!(author(None, true), "agent");
        assert_eq!(author(None, false), "owner");
    }
}
