//! Workspace and project rules shared by the guarded HTTP actions.
mod pr;
mod removal;
mod workspace;
pub use pr::verify_pr_checkout;
pub use removal::{can_delete, removal_blocker};
pub use workspace::{
    Mode, NewWorkspace, create_workspace, create_workspace_for_repo, defaults, options,
    setup_script, worktree_parent,
};

use super::{
    choices::{OwnerChoices, ViewState},
    discovery,
    tree::{Project, Tree, Workspace},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
    process::{Command, Output},
    time::{Duration, Instant},
};

#[derive(Debug)]
pub enum Error {
    Forbidden,
    Invalid(String),
    Failed(String),
    Read(String),
    /// A new branch's name is taken: by a worktree at `path`, or by a branch with none.
    Exists {
        branch: String,
        path: Option<String>,
    },
}
impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        Self::Failed(error.to_string())
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Forbidden => f.write_str("path is outside the allowed project or workspace"),
            Self::Invalid(m) | Self::Failed(m) | Self::Read(m) => f.write_str(m),
            Self::Exists { branch, path } => match path {
                Some(path) => write!(f, "The branch {branch} is already open at {path}"),
                None => write!(f, "The branch {branch} already exists, with no worktree"),
            },
        }
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateProject {
    pub path: String,
    pub name: String,
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportProject {
    pub path: String,
    #[serde(rename = "as")]
    pub kind: Option<ImportAs>,
}
#[derive(Clone, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ImportAs {
    Git,
    Folder,
}

pub fn checked_path(root: &Path, path: &str, existing: bool) -> Result<PathBuf> {
    let path = Path::new(path);
    if !path.is_absolute() || path.as_os_str().is_empty() {
        return Err(Error::Forbidden);
    }
    let path = normalize(path);
    let mut ancestor = path.as_path();
    let mut suffix = Vec::new();
    while !ancestor.exists() {
        if std::fs::symlink_metadata(ancestor).is_ok() {
            return Err(Error::Forbidden);
        }
        suffix.push(ancestor.file_name().ok_or(Error::Forbidden)?);
        ancestor = ancestor.parent().ok_or(Error::Forbidden)?;
    }
    if existing && !suffix.is_empty() {
        return Err(Error::Forbidden);
    }
    let mut resolved = std::fs::canonicalize(ancestor).map_err(|_| Error::Forbidden)?;
    if !resolved.is_dir() {
        return Err(Error::Forbidden);
    }
    for part in suffix.into_iter().rev() {
        resolved.push(part);
    }
    let home = std::fs::canonicalize(root).map_err(|_| Error::Forbidden)?;
    if resolved.starts_with(&home) {
        return Err(Error::Forbidden);
    }
    Ok(resolved)
}
fn normalize(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::ParentDir => {
                result.pop();
            }
            Component::CurDir => {}
            _ => result.push(part.as_os_str()),
        }
    }
    result
}
pub fn project<'a>(tree: &'a Tree, path: &str) -> Result<&'a Project> {
    if !Path::new(path).is_absolute() {
        return Err(Error::Forbidden);
    }
    tree.projects
        .iter()
        .find(|p| p.path == path)
        .ok_or(Error::Forbidden)
}
pub fn workspace<'a>(tree: &'a Tree, path: &str) -> Result<(&'a Project, &'a Workspace)> {
    if !Path::new(path).is_absolute() {
        return Err(Error::Forbidden);
    }
    tree.projects
        .iter()
        .find_map(|p| p.workspaces.iter().find(|w| w.path == path).map(|w| (p, w)))
        .ok_or(Error::Forbidden)
}
pub const SLUG_MAX_CHARS: usize = 40;
pub fn slug(name: &str) -> String {
    let mut slug = String::new();
    for c in name.trim().chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c.to_ascii_lowercase());
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    let slug = slug.trim_matches('-');
    if slug.is_empty() {
        "task".into()
    } else {
        slug.chars().take(SLUG_MAX_CHARS).collect()
    }
}
pub fn branch_name(name: &str, prefix: &str) -> Option<String> {
    if name.trim().is_empty() {
        return None;
    }
    let branch = format!("{}{}", prefix.trim(), slug(name));
    super::pr_meta::valid_git_ref_name(&branch).then_some(branch)
}
const GIT_TIMEOUT: Duration = Duration::from_secs(10);
const FETCH_TIMEOUT: Duration = Duration::from_secs(60);

pub fn git(path: &str, args: &[&str]) -> Result<Output> {
    git_until(path, args, Instant::now() + FETCH_TIMEOUT)
}

pub(super) fn git_until(path: &str, args: &[&str], deadline: Instant) -> Result<Output> {
    git_with_hooks(path, args, deadline, true)
}

fn git_with_hooks(path: &str, args: &[&str], deadline: Instant, hooks: bool) -> Result<Output> {
    let now = Instant::now();
    if now >= deadline {
        return Err(Error::Failed("Git command deadline expired".into()));
    }
    let mut command = crate::process::git(path, &[]);
    if !hooks {
        command.args(["-c", "core.hooksPath=/dev/null"]);
    }

    command
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("LC_ALL", "C");
    let timeout = if args.first() == Some(&"fetch") {
        FETCH_TIMEOUT
    } else {
        GIT_TIMEOUT
    };
    Ok(discovery::command_output(&mut command, deadline.min(now + timeout), None)?.0)
}
pub(super) fn output(output: Output) -> Result<String> {
    if !output.status.success() {
        let message = if output.stderr.is_empty() {
            &output.stdout
        } else {
            &output.stderr
        };
        return Err(Error::Failed(
            String::from_utf8_lossy(message).trim().into(),
        ));
    }
    Ok(String::from_utf8_lossy(&output.stdout).trim().into())
}
pub fn check_git(path: &str, args: &[&str]) -> Result<String> {
    output(git(path, args)?)
}

/// The GitHub repository that a fetch from origin actually reaches, as `owner/repo`.
pub fn github_origin(path: &str) -> Result<String> {
    github_origin_until(path, Instant::now() + GIT_TIMEOUT)
}

pub(super) fn github_origin_until(path: &str, deadline: Instant) -> Result<String> {
    let url = output(git_until(
        path,
        &["remote", "get-url", "--", "origin"],
        deadline,
    )?)?;
    super::github::repository(&url)
        .ok_or_else(|| Error::Invalid("This project has no GitHub origin".into()))
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct References {
    pub default_branch: Option<String>,
    pub local: Vec<String>,
    pub remote: Vec<String>,
    pub held: BTreeSet<String>,
    /// Each checked-out branch but the default, with its worktree, so "+" can open it.
    pub checkouts: BTreeMap<String, String>,
    pub branches: Vec<String>,
    pub bases: Vec<String>,
}
fn has_ref(path: &str, reference: &str) -> Result<bool> {
    let out = git(path, &["show-ref", "--verify", "--quiet", reference])?;
    match out.status.code() {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => output(out).map(|_| false),
    }
}
fn default_reference(path: &str, bare: bool) -> Result<Option<String>> {
    let deadline = Instant::now() + GIT_TIMEOUT;
    if let Some(name) = discovery::local_default_branch(path, bare, deadline)? {
        let local = format!("refs/heads/{name}");
        if has_ref(path, &local)? {
            return Ok(Some(local));
        }
        let remote = format!("refs/remotes/origin/{name}");
        // A bare HEAD can name an unborn branch. Do not substitute an unrelated main.
        if bare && !has_ref(path, &remote)? {
            return Ok(None);
        }
        return Ok(Some(remote));
    }

    for branch in ["main", "master"] {
        let reference = format!("refs/heads/{branch}");
        if has_ref(path, &reference)? {
            return Ok(Some(reference));
        }
    }
    let head = git(path, &["symbolic-ref", "--quiet", "HEAD"])?;
    if head.status.success() {
        let head = output(head)?;
        if has_ref(path, &head)? {
            return Ok(Some(head));
        }
    }
    let head = git(path, &["rev-parse", "--verify", "--quiet", "HEAD^{commit}"])?;
    if head.status.code() == Some(1) {
        return Ok(None);
    }
    output(head).map(Some)
}
pub fn references(common: &str) -> Result<References> {
    let raw = check_git(
        common,
        &[
            "for-each-ref",
            // Newest commit first, so the branch the owner worked on last is near the top.
            "--sort=-committerdate",
            "--format=%(refname:lstrip=2)%00%(refname)",
            "refs/heads",
            "refs/remotes/origin",
        ],
    )?;

    let listing = git(common, &["worktree", "list", "--porcelain", "-z"])?;
    if !listing.status.success() {
        output(listing)?;
        unreachable!();
    }
    let worktrees = discovery::parse_worktrees(&listing.stdout);
    let bare = worktrees.iter().any(|w| w.bare);
    let default_branch: Option<String> = default_reference(common, bare)?.map(|s| {
        s.strip_prefix("refs/heads/")
            .or_else(|| s.strip_prefix("refs/remotes/"))
            .unwrap_or(&s)
            .into()
    });

    let mut local = Vec::new();
    let mut remote = Vec::new();
    for line in raw.lines() {
        if let Some((name, reference)) = line.split_once('\0') {
            if reference.starts_with("refs/heads/") {
                local.push(name.into());
            } else if reference != "refs/remotes/origin/HEAD" {
                remote.push(name.into());
            }
        }
    }
    for list in [&mut local, &mut remote] {
        list.sort_by_key(|b| Some(b) != default_branch.as_ref());
    }

    let held: BTreeSet<_> = worktrees.iter().filter_map(|w| w.branch.clone()).collect();
    let checkouts = worktrees
        .into_iter()
        .filter_map(|w| Some((w.branch?, w.path)))
        .filter(|(branch, _)| Some(branch) != default_branch.as_ref())
        .collect();
    let branches = local
        .iter()
        .filter(|b| !held.contains(*b))
        .chain(remote.iter().filter(|b| {
            let name = b.strip_prefix("origin/").unwrap_or(b);
            !local.iter().any(|b| b == name) && !held.contains(name)
        }))
        .cloned()
        .collect();
    // New work starts from origin's default branch, fetched at create, when origin has it.
    let origin_default = default_branch
        .as_ref()
        .map(|b| format!("origin/{b}"))
        .filter(|b| remote.contains(b));
    let first = origin_default.or_else(|| default_branch.clone());
    let mut bases: Vec<String> = first.clone().into_iter().collect();
    bases.extend(
        local
            .iter()
            .chain(&remote)
            .filter(|b| Some(*b) != first.as_ref())
            .cloned(),
    );
    Ok(References {
        default_branch,
        local,
        remote,
        held,
        checkouts,
        branches,
        bases,
    })
}
pub fn common(project: &Project) -> Option<&str> {
    project.id.strip_prefix("repository:")
}
#[derive(Debug, Serialize, PartialEq)]
#[serde(tag = "state", content = "reason", rename_all = "kebab-case")]
pub enum FirstCommit {
    Made,
    SkippedNoIdentity,
    Failed(String),
}
impl FirstCommit {
    pub fn notice(&self) -> Option<String> {
        match self {
            Self::Made => None,
            Self::SkippedNoIdentity => Some("Created without a first commit, because git has no user.name and user.email. Set them, then commit once; until then workspaces start orphan branches.".into()),
            Self::Failed(reason) => Some(format!("Created without a first commit. {reason}")),
        }
    }
}
pub fn initialize_project(path: &str) -> Result<FirstCommit> {
    check_git(path, &["init", "-q"])?;
    let ignore = Path::new(path).join(".gitignore");
    let existing = match std::fs::read_to_string(&ignore) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(e.into()),
    };
    if !existing.lines().any(|line| line == "tmp/") {
        std::fs::write(
            &ignore,
            format!(
                "{existing}{}tmp/\n",
                if existing.is_empty() || existing.ends_with('\n') {
                    ""
                } else {
                    "\n"
                }
            ),
        )?;
    }
    for key in ["user.name", "user.email"] {
        let identity = git(path, &["config", key])?;
        if identity.status.code() == Some(1) {
            return Ok(FirstCommit::SkippedNoIdentity);
        }
        if output(identity)?.is_empty() {
            return Ok(FirstCommit::SkippedNoIdentity);
        }
    }
    check_git(path, &["add", ".gitignore"])?;
    Ok(
        match check_git(path, &["commit", "-q", "-m", "Create project"]) {
            Ok(_) => FirstCommit::Made,
            Err(e) => FirstCommit::Failed(e.to_string()),
        },
    )
}
pub fn is_repository(path: &str) -> Result<bool> {
    let out = git(path, &["rev-parse", "--git-dir"])?;
    if out.status.success() {
        return Ok(true);
    }
    if String::from_utf8_lossy(&out.stderr).contains("not a git repository") {
        return Ok(false);
    }
    output(out).map(|_| true)
}
pub fn remember(owner: &mut OwnerChoices, path: &str, project: &str) {
    owner.removed_projects.remove(path);
    owner.removed_projects.remove(project);
    if !owner.project_paths.iter().any(|p| p == path) {
        owner.project_paths.push(path.into());
    }
}
pub fn project_path(path: &str) -> String {
    discovery::resolve(path)
        .map(|common| {
            let common = Path::new(&common);
            if common
                .file_name()
                .is_some_and(|n| n == ".git" || n == ".bare")
            {
                common
                    .parent()
                    .unwrap_or(common)
                    .to_string_lossy()
                    .into_owned()
            } else {
                common.to_string_lossy().into_owned()
            }
        })
        .unwrap_or_else(|| path.into())
}
pub fn remove_project(
    owner: &mut OwnerChoices,
    state: &mut ViewState,
    project: &Project,
    paths: &[String],
) {
    owner
        .project_paths
        .retain(|p| p != &project.path && !paths.contains(p));
    owner.removed_projects.insert(project.path.clone());
    let workspaces: Vec<_> = project.workspaces.iter().map(|w| w.path.clone()).collect();
    owner.remove_project(&project.path, &workspaces);
    for path in &workspaces {
        clear_selection(state, path);
    }
}
/// Forgets the owner choices and the selection of a removed worktree.
pub fn forget_workspace(owner: &mut OwnerChoices, state: &mut ViewState, workspace: &str) {
    owner.pinned.remove(workspace);
    owner.archived.remove(workspace);
    owner.names.remove(workspace);
    owner.tabs.remove(workspace);
    owner.project_paths.retain(|path| path != workspace);
    clear_selection(state, workspace);
}

pub fn clear_selection(state: &mut ViewState, workspace: &str) {
    if state.selected_workspace.as_deref() == Some(workspace) {
        state.selected_workspace = None;
        state.selected_child = None;
    }
    state.selected_chats.remove(workspace);
    state.tab_history.remove(workspace);
}
pub fn impact(project: &Project, workspace: &Workspace, live_agents: usize) -> Result<Value> {
    let mut dirty_files = Vec::new();
    let mut ignored = Vec::new();
    let mut blocker = None;
    if common(project).is_some() && !workspace.missing && !workspace.removed {
        let status = git(
            &workspace.path,
            &["status", "--porcelain", "--ignored=matching", "-z"],
        )?;
        if !status.status.success() {
            output(status)?;
            unreachable!();
        }
        let mut chunks = status.stdout.split(|b| *b == 0);
        while let Some(line) = chunks.next() {
            if line.len() < 4 {
                continue;
            }
            let path = String::from_utf8_lossy(&line[3..]).into_owned();
            if line.starts_with(b"!! ") {
                ignored.push(path);
            } else {
                dirty_files.push(path);
            }
            if line[0] == b'R' || line[1] == b'R' || line[0] == b'C' || line[1] == b'C' {
                chunks.next();
            }
        }
        blocker = removal_blocker(&workspace.path)?;
    } else if workspace.removed {
        blocker = Some("These worktrees are already removed. Archive their chats instead.".into());
    }
    Ok(
        json!({"workspace":workspace.path,"liveAgents":live_agents,"confirmationRequired": live_agents > 0,
        "branch":workspace.branch,"dirtyFiles":dirty_files,"ignoredFiles":ignored,"ignoredCount":ignored.len(),
        "firstIgnoredPath":ignored.first(),"canDelete":can_delete(project,workspace),"deleteBlocker":blocker,
        "prunePaths":project.workspaces.iter().filter(|w| w.missing && !w.removed).map(|w| &w.path).collect::<Vec<_>>() }),
    )
}

pub fn live_targets(
    sessions: &[Value],
    listing: Option<&Value>,
    mut single: impl FnMut(&Value) -> std::result::Result<Vec<Value>, String>,
) -> Result<Vec<(String, String)>> {
    let mut children = Vec::new();
    let mut chairs = Vec::new();
    for session in sessions {
        let id = session["id"]
            .as_str()
            .ok_or_else(|| Error::Failed("session has no id".into()))?;
        let agents = if let Some(agents) = listing.and_then(|v| v[id].as_array()) {
            agents.clone()
        } else if session["adapter"]
            .as_str()
            .is_none_or(|a| a.trim().is_empty())
            || (listing.is_some() && session["agents"].as_u64() == Some(0))
        {
            Vec::new()
        } else {
            single(session).map_err(|_| {
                Error::Failed(format!(
                    "Swarm could not read the agents of “{id}”. Try again."
                ))
            })?
        };
        for agent in agents.iter().filter(|a| a["alive"] == true) {
            let agent = agent["id"]
                .as_str()
                .ok_or_else(|| Error::Failed("agent has no id".into()))?;
            let target = (id.to_owned(), agent.to_owned());
            if agent == "orchestrator" || session["chair_id"].as_str() == Some(agent) {
                chairs.push(target);
            } else {
                children.push(target);
            }
        }
    }
    children.extend(chairs);
    Ok(children)
}
