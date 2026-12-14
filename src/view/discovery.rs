//! Slow filesystem and subprocess reads, kept outside the pure view models.
mod titles;
pub use titles::{last_reply, read_title};

use super::{
    choices::OwnerChoices,
    lifecycle,
    tree::{self, Checkout, ProjectFact, WorkspaceFact},
};
use serde_json::Value;
use std::{
    collections::{BTreeMap, BTreeSet},
    io,
    path::Path,
    process::{Command, Output},
    time::{Duration, Instant, UNIX_EPOCH},
};

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(5);

pub fn now() -> i64 {
    crate::now() as i64
}

/// Drain stdout while waiting, and reap the child on timeout.
pub fn run(program: &str, args: &[&str], seconds: u64) -> Option<Vec<u8>> {
    let mut command = Command::new(program);
    command.args(args);
    run_command(&mut command, seconds)
        .ok()
        .filter(|output| output.status.success())
        .map(|output| output.stdout)
}

#[derive(Debug)]
pub struct DeadlineExpired;

pub(super) fn run_before(
    program: &str,
    args: &[&str],
    deadline: Instant,
) -> Result<Option<Vec<u8>>, DeadlineExpired> {
    if command_seconds_left(deadline).is_none() {
        return Err(DeadlineExpired);
    }
    let mut command = Command::new(program);
    command.args(args);
    match command_output(&mut command, deadline, None) {
        Ok((output, _)) if output.status.success() => Ok(Some(output.stdout)),
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Err(DeadlineExpired),
        _ => Ok(None),
    }
}

pub fn run_command(command: &mut Command, seconds: u64) -> Result<Output, String> {
    command_output(command, Instant::now() + Duration::from_secs(seconds), None)
        .map(|(output, _)| output)
        .map_err(|error| error.to_string())
}

/// Stops the command at the first byte over `limit`. An overflow can return a killed status.
pub fn run_command_capped(
    command: &mut Command,
    seconds: u64,
    limit: usize,
) -> Result<(Output, bool), String> {
    command_output(
        command,
        Instant::now() + Duration::from_secs(seconds),
        Some(limit),
    )
    .map_err(|error| error.to_string())
}

pub(crate) fn command_output(
    command: &mut Command,
    deadline: Instant,
    stdout_cap: Option<usize>,
) -> io::Result<(Output, bool)> {
    use crate::process::{Limit, Outcome};
    match crate::process::run(
        command,
        Limit {
            stdout_cap,
            ..Limit::until(deadline)
        },
    )? {
        Outcome::Exited(output, overflow) => Ok((output, overflow)),
        Outcome::TimedOut => Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "command timed out or could not be read",
        )),
    }
}

fn git(path: &str, args: &[&str]) -> Option<String> {
    crate::process::git_text(path, args, DISCOVERY_TIMEOUT)
}
pub fn resolve(path: &str) -> Option<String> {
    // A nested bare hub takes precedence over Git's surrounding checkout discovery.
    for ancestor in Path::new(path).ancestors() {
        let bare = ancestor.join(".bare");
        if bare.is_dir() {
            return Some(bare.to_string_lossy().into_owned());
        }
        let git = ancestor.join(".git");
        if git.is_dir() {
            return Some(git.to_string_lossy().into_owned());
        }
        if let Ok(pointer) = std::fs::read_to_string(&git)
            && let Some(directory) = pointer.trim().strip_prefix("gitdir: ")
        {
            let directory = ancestor.join(directory);
            if let Ok(common) = std::fs::read_to_string(directory.join("commondir")) {
                return std::fs::canonicalize(directory.join(common.trim()))
                    .ok()
                    .map(|p| p.to_string_lossy().into_owned());
            }
        }
    }
    git(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )
}

/// The project a folder belongs to. All worktrees of one repository share the id, so the app's
/// project list and the project board agree on it.
pub fn project_id(path: &str) -> String {
    id_for(path, resolve(path).as_deref())
}
fn id_for(path: &str, common: Option<&str>) -> String {
    common.map_or_else(|| format!("folder:{path}"), |c| format!("repository:{c}"))
}

/// Only a bare hub may use its own HEAD as the default (ADR 0146). Match
/// `task::default_branch`, but keep discovery's bounded Git reads.
pub(super) fn local_default_branch(
    common: &str,
    bare: bool,
    deadline: Instant,
) -> Result<Option<String>, lifecycle::Error> {
    let symbolic = |reference: &str, prefix: &str| {
        let result = lifecycle::git_until(common, &["symbolic-ref", "-q", reference], deadline)?;
        if result.status.code() == Some(1) {
            return Ok(None);
        }
        let value = lifecycle::output(result)?;
        let branch = value
            .strip_prefix(prefix)
            .filter(|name| super::pr_meta::valid_git_ref_name(name))
            .ok_or_else(|| lifecycle::Error::Invalid("Invalid default branch reference".into()))?;
        Ok(Some(branch.to_owned()))
    };

    let origin = symbolic("refs/remotes/origin/HEAD", "refs/remotes/origin/")?;
    if bare && origin.is_none() {
        symbolic("HEAD", "refs/heads/")
    } else {
        Ok(origin)
    }
}

/// An empty branch after a successful Git read means detached HEAD.
pub(super) fn checkout(path: &str, branch: &str) -> Option<Checkout> {
    if let Some(meta) = super::pr_meta::read_pr_meta(Path::new(path)) {
        return (meta.local_branch().unwrap_or_default() == branch).then_some(Checkout::Pr(meta));
    }
    (!branch.is_empty()).then(|| Checkout::Branch(branch.into()))
}

pub fn parse_worktrees(bytes: &[u8]) -> Vec<WorkspaceFact> {
    let mut result = Vec::new();
    let mut current: Option<WorkspaceFact> = None;
    for token in bytes.split(|b| *b == 0) {
        let line = String::from_utf8_lossy(token);
        if let Some(path) = line.strip_prefix("worktree ") {
            if let Some(value) = current.take() {
                result.push(value);
            }
            current = Some(WorkspaceFact {
                path: path.into(),
                ..Default::default()
            });
        } else if let Some(value) = &mut current {
            if let Some(branch) = line.strip_prefix("branch refs/heads/") {
                value.branch = Some(branch.into());
            } else if line == "bare" {
                value.bare = true;
            } else if line == "detached" {
                value.detached = true;
            } else if line == "locked" || line.starts_with("locked ") {
                value.locked = true;
            } else if line == "prunable" || line.starts_with("prunable ") {
                value.missing = true;
            }
        }
    }
    if let Some(value) = current {
        result.push(value);
    }
    result
}

fn worktree_facts(common: &str) -> (Vec<WorkspaceFact>, Option<String>) {
    let deadline = Instant::now() + DISCOVERY_TIMEOUT;
    let mut workspaces = run_before(
        "git",
        &["-C", common, "worktree", "list", "--porcelain", "-z"],
        deadline,
    )
    .ok()
    .flatten()
    .map(|b| parse_worktrees(&b))
    .unwrap_or_default();
    let bare = workspaces.iter().any(|w| w.bare);
    let default = local_default_branch(common, bare, deadline).ok().flatten();

    // All sidecar checks share the discovery budget, including worktree-specific origin reads.
    for ws in &mut workspaces {
        ws.hub_main =
            bare && !ws.bare && !ws.detached && ws.branch.is_some() && ws.branch == default;
        if !ws.bare
            && !ws.missing
            && Instant::now() < deadline
            && let Some(meta) = super::pr_meta::read_pr_meta(Path::new(&ws.path))
            && meta.local_branch() == ws.branch.as_deref()
            && lifecycle::github_origin_until(&ws.path, deadline)
                .is_ok_and(|repo| repo == meta.repo)
        {
            ws.pr_meta = Some(meta);
        }
    }
    (workspaces, default)
}

#[derive(Clone, Default)]
pub struct Discovery {
    catalog_at: Option<i64>,
    catalog_paths: BTreeSet<String>,
    catalog: Vec<ProjectFact>,
    /// Per session: the log, its title, when it was read, and the log's mtime then.
    titles: BTreeMap<String, (String, Option<String>, i64, Option<u128>)>,
}
impl Discovery {
    pub fn forget_catalog(&mut self) {
        self.catalog_at = None;
    }
    pub fn augment(&mut self, snapshot: &mut Value, owner: &OwnerChoices, at: i64) {
        let paths: BTreeSet<String> = snapshot["sessions"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| s["cwd"].as_str().map(str::to_owned))
            .chain(owner.project_paths.iter().cloned())
            .collect();
        if self.catalog_paths != paths || self.catalog_at.is_none_or(|last| at - last >= 10) {
            self.catalog_at = Some(at);
            self.catalog_paths = paths.clone();
            let mut projects: BTreeMap<String, ProjectFact> = BTreeMap::new();
            for path in paths {
                let common = resolve(&path);
                let project_path = common
                    .as_ref()
                    .map(|c| {
                        if [".git", ".bare"].contains(&tree::basename(c).as_str()) {
                            Path::new(c)
                                .parent()
                                .unwrap()
                                .to_string_lossy()
                                .into_owned()
                        } else {
                            c.clone()
                        }
                    })
                    .unwrap_or_else(|| path.clone());

                let id = id_for(&path, common.as_deref());
                let project = projects.entry(id.clone()).or_insert_with(|| {
                    let (workspaces, default_branch) = if let Some(common) = &common {
                        worktree_facts(common)
                    } else {
                        let folder = WorkspaceFact {
                            path: path.clone(),
                            ..Default::default()
                        };
                        (vec![folder], None)
                    };

                    let launch_directory = workspaces
                        .iter()
                        .find(|w| !w.bare && !w.detached && w.branch.as_deref() == Some("main"))
                        .or_else(|| workspaces.iter().find(|w| !w.bare))
                        .map(|w| w.path.clone())
                        .unwrap_or_else(|| project_path.clone());
                    ProjectFact {
                        id,
                        path: project_path,
                        common,
                        default_branch,
                        launch_directory,
                        workspaces,
                    }
                });

                if owner.project_paths.contains(&path) {
                    project.launch_directory = path;
                }
            }
            self.catalog = projects.into_values().collect();
        }
        snapshot["projects"] = serde_json::to_value(&self.catalog).unwrap();
        // Archived sessions get the same facts, so the sidebar folds them under their workspace.
        for key in ["sessions", "archived"] {
            let Some(sessions) = snapshot[key].as_array_mut() else {
                continue;
            };
            for session in sessions {
                let cwd = session["cwd"].as_str().unwrap_or_default().to_owned();
                // A catalog workspace at the deepest path wins over a surrounding plain folder.
                let project = self
                    .catalog
                    .iter()
                    .filter(|p| {
                        p.path == cwd
                            || p.common.as_deref() == Some(&cwd)
                            || p.workspaces.iter().any(|w| tree::contains(&cwd, &w.path))
                            || (p.common.is_some() && tree::contains(&cwd, &p.path))
                    })
                    .max_by_key(|p| {
                        p.workspaces
                            .iter()
                            .filter(|w| tree::contains(&cwd, &w.path))
                            .map(|w| w.path.len())
                            .max()
                            .unwrap_or(p.path.len())
                    });
                if let Some(project) = project {
                    session["project_id"] = Value::String(project.id.clone());
                    session["project"] = Value::String(project.path.clone());
                    session["workspace"] = Value::String(
                        project
                            .workspaces
                            .iter()
                            .filter(|w| !w.bare && tree::contains(&cwd, &w.path))
                            .max_by_key(|w| w.path.len())
                            .map(|w| w.path.clone())
                            .unwrap_or(cwd.clone()),
                    );
                    session["folder_missing"] = Value::Bool(!Path::new(&cwd).exists());
                }
                if let Some(log) = session["chair_log"].as_str().map(str::to_owned) {
                    let modified = std::fs::metadata(&log)
                        .and_then(|m| m.modified())
                        .and_then(|t| t.duration_since(UNIX_EPOCH).map_err(std::io::Error::other))
                        .ok();
                    if let Some(modified) = modified {
                        session["chair_log_activity"] = Value::from(modified.as_secs());
                    }
                    let modified = modified.map(|m| m.as_nanos());
                    let id = session["id"].as_str().unwrap_or_default().to_owned();
                    // A chat with no title yet reads its log on each change; the agent can retitle a
                    // titled one, so that is read again at most every 30 s while the log grows.
                    if !self
                        .titles
                        .get(&id)
                        .is_some_and(|(path, title, last, seen)| {
                            *path == log
                                && (*seen == modified || (title.is_some() && at - last < 30))
                        })
                    {
                        self.titles
                            .insert(id.clone(), (log.clone(), read_title(&log), at, modified));
                    }
                    if let Some((_, Some(title), _, _)) = self.titles.get(&id) {
                        session["title"] = Value::String(title.clone());
                    }
                }
            }
        }
    }
}
pub(super) fn command_seconds_left(deadline: Instant) -> Option<u64> {
    let seconds = deadline.saturating_duration_since(Instant::now()).as_secs();
    (seconds > 0).then_some(seconds)
}

pub(super) fn workspace_dirty(path: &str, deadline: Instant) -> Option<usize> {
    let seconds = command_seconds_left(deadline)?;
    run(
        "git",
        &["-C", path, "status", "--porcelain=v1", "-z"],
        seconds.min(5),
    )
    .map(|b| dirty_count(&b))
}

pub fn dirty_count(bytes: &[u8]) -> usize {
    let mut paths = BTreeSet::new();
    let mut chunks = bytes.split(|b| *b == 0);
    while let Some(line) = chunks.next() {
        if line.len() < 4 {
            continue;
        }
        paths.insert(line[3..].to_vec());
        if line[0] == b'R' || line[1] == b'R' || line[0] == b'C' || line[1] == b'C' {
            chunks.next();
        }
    }
    paths.len()
}
