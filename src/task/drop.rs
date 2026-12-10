//! Task worktree removal: open-ask and unlanded-work checks, broken-pointer cleanup under owner
//! `--force`, and shared execution for direct owner drops and server-routed agent drops.

use super::*;

/// Why a task worktree still holds work the default branch lacks, or None. With `force`, only
/// uncommitted changes count: a squash or rebase merge leaves commits that the default branch
/// holds under other ids.
fn unlanded(
    path: &Path,
    branch: &str,
    default: &str,
    force: bool,
) -> Result<Option<String>, String> {
    let status = git(path, &["status", "--porcelain"]).ok_or("git status failed")?;
    if !status.is_empty() {
        return Ok(Some(
            "it has uncommitted changes; land it with `swarm task land`, or ask the owner".into(),
        ));
    }

    if force {
        return Ok(None);
    }

    let ahead = git(
        path,
        &["rev-list", "--count", &format!("{default}..{branch}")],
    )
    .ok_or("git rev-list failed")?;
    Ok((ahead != "0").then(|| {
        format!(
            "it has {ahead} commit(s) that {default} does not have; land it with `swarm task land`, or, when it merged as a squash or a rebase, ask the owner to run `swarm task drop {branch} --force`"
        )
    }))
}

/// Why the worktree's to-do list keeps it, or None. A list that cannot be read keeps it too. The
/// reason names at most `SHOWN` items, each cut to `TEXT_CHARS`, because it goes into reports and
/// the app.
pub(crate) fn open_asks(path: &Path) -> Option<String> {
    const SHOWN: usize = 5;
    const TEXT_CHARS: usize = 80;

    match crate::todo::open_for_you(path) {
        Ok(open) if open.is_empty() => None,
        Ok(open) => {
            let mut named: Vec<String> = open
                .iter()
                .take(SHOWN)
                .map(|item| {
                    format!(
                        "#{} {}",
                        item.id,
                        crate::view::tree::shorten(&item.text, TEXT_CHARS)
                    )
                })
                .collect();

            if open.len() > SHOWN {
                named.push(format!(
                    "and {} more (`swarm todo list`)",
                    open.len() - SHOWN
                ));
            }

            Some(format!(
                "it has {} open item(s) for you: {}; close or withdraw each with `swarm todo --in '{}' done <id> \"<reason>\"`",
                open.len(),
                named.join(", "),
                path.display()
            ))
        }
        Err(error) => Some(format!("its to-do list cannot be read ({error})")),
    }
}

/// Who asked to drop a task. Server drops never allow `force` (ADR 0173).
#[derive(Clone, Copy)]
pub(super) enum DropCaller {
    Owner { force: bool },
    Server,
}

impl DropCaller {
    fn force(self) -> bool {
        matches!(self, Self::Owner { force: true })
    }

    fn scrub(self) -> bool {
        matches!(self, Self::Server)
    }
}

/// Returns the canonical path of `path` when it is a real (non-symlink) leftover worktree folder
/// whose `.git` file points at a missing admin folder under `<hub.common>/worktrees/`.
fn broken_hub_worktree(hub: &Hub, path: &Path) -> Option<PathBuf> {
    if !std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_dir()) {
        return None;
    }

    let real = std::fs::canonicalize(path).ok()?;
    if real.starts_with(&hub.main)
        || hub.main.starts_with(&real)
        || real.starts_with(&hub.common)
        || hub.common.starts_with(&real)
    {
        return None;
    }

    let git_file = real.join(".git");
    if !std::fs::symlink_metadata(&git_file).is_ok_and(|meta| meta.file_type().is_file()) {
        return None;
    }

    let pointer = std::fs::read_to_string(&git_file).ok()?;
    let target = real.join(pointer.trim().strip_prefix("gitdir: ")?);
    if target.exists() || target.file_name().is_none() {
        return None;
    }

    let worktrees = std::fs::canonicalize(hub.common.join("worktrees")).ok()?;
    let parent = target
        .parent()
        .and_then(|p| std::fs::canonicalize(p).ok())?;
    (parent == worktrees).then_some(real)
}

fn record_mismatch(branch: &str) -> String {
    format!("the record of {branch} does not match its folder")
}

/// Removes every entry in `path` except `.git` first, then removes `path` itself so a partial
/// failure leaves the broken `.git` pointer intact for a retry.
fn remove_broken_worktree(path: &Path) -> Result<(), String> {
    let entries = std::fs::read_dir(path)
        .map_err(|error| format!("could not read {}: {error}", path.display()))?;

    for entry in entries {
        let entry = entry.map_err(|error| format!("could not read {}: {error}", path.display()))?;
        if entry.file_name() == ".git" {
            continue;
        }

        let entry_path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| format!("could not inspect {}: {error}", entry_path.display()))?;

        if file_type.is_dir() {
            std::fs::remove_dir_all(&entry_path)
                .map_err(|error| format!("could not remove {}: {error}", entry_path.display()))?;
        } else {
            std::fs::remove_file(&entry_path)
                .map_err(|error| format!("could not remove {}: {error}", entry_path.display()))?;
        }
    }

    std::fs::remove_dir_all(path)
        .map_err(|error| format!("could not remove {}: {error}", path.display()))
}

/// Checks that `task` belongs to `hub` and has no open asks or unlanded work that blocks a drop.
/// Returns `Ok(Some(real))` when `task.path` is a broken worktree folder that owner `--force` may
/// clean.
pub(super) fn validate_drop(
    hub: &Hub,
    task: &Task,
    caller: DropCaller,
) -> Result<Option<PathBuf>, String> {
    let path = Path::new(&task.path);
    if !task.branch.starts_with(PREFIX) {
        return Err(record_mismatch(&task.branch));
    }

    if !path.is_dir() {
        return Ok(None);
    }

    let broken = broken_hub_worktree(hub, path);
    let check_path = broken.as_deref().unwrap_or(path);
    if broken.is_none() {
        // The record is a file an agent can write, so the folder must be this hub's worktree of a
        // task branch before checking its to-do list or letting Worktrunk remove it.
        if super::worktree_on_branch(path, &hub.common, &task.branch).is_err() {
            return Err(record_mismatch(&task.branch));
        }
    }

    // Open owner asks block every drop, also with `force`: the owner's consent to remove the
    // worktree does not answer its asks (ADR 0183).
    if let Some(why) = open_asks(check_path) {
        return Err(format!("{} was not dropped, because {why}", task.branch));
    }

    if let Some(broken_dir) = broken {
        if caller.force() {
            return Ok(Some(broken_dir));
        }
        return Err(format!(
            "{} has a broken .git pointer from an earlier removal; ask the owner to run `swarm task drop {} --force`",
            task.branch, task.branch
        ));
    }

    if let Some(why) = unlanded(path, &task.branch, &hub.default, caller.force())? {
        return Err(format!("{} was not dropped, because {why}", task.branch));
    }

    Ok(None)
}

/// Validates and removes `task` (its worktree if still on disk, and its record).
pub(super) fn execute_drop(
    root: &Path,
    wt: &Path,
    hub: &Hub,
    task: &Task,
    caller: DropCaller,
) -> Result<Task, String> {
    let broken = validate_drop(hub, task, caller)?;
    let path = Path::new(&task.path);

    if let Some(broken_dir) = &broken {
        remove_broken_worktree(broken_dir)?;
    } else if path.is_dir() {
        let mut args = vec!["remove", &task.branch, "--foreground", "--format", "json"];
        if caller.force() {
            // Worktrunk keeps a branch that is not merged; the owner said its work landed.
            args.push("--force-delete");
        }
        run(wt, &hub.main, &args, caller.scrub())?;
    }

    if broken.is_some() {
        let branch_ref = format!("refs/heads/{}", task.branch);
        if ref_exists(&hub.common, &branch_ref) {
            run(
                Path::new("git"),
                &hub.common,
                &["branch", "-D", &task.branch],
                false,
            )?;
        }
    }

    let _ = std::fs::remove_file(record_path(root, &task.repo, &task.branch));
    Ok(task.clone())
}

/// `swarm task drop [<name>] [--force]`: remove a task worktree that holds no work the default
/// branch lacks, and its record. `force` also removes one whose commits the default branch
/// lacks, with its branch.
pub fn drop(
    root: &Path,
    wt: &Path,
    cwd: &Path,
    name: Option<&str>,
    force: bool,
) -> Result<Task, String> {
    let (hub, task) = find_task(root, cwd, name)?;
    execute_drop(root, wt, &hub, &task, DropCaller::Owner { force })
}
