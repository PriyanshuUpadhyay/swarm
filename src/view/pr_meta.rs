//! The requested GitHub PR, scoped to one worktree's gitdir and its branch or detached commit.

use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

const FILE: &str = "swarm-pr.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrWorktreeMeta {
    pub repo: String,
    pub pr: u64,
    pub head_ref_name: String,
    pub is_cross_repository: bool,
    /// The remote default may be known only at placement, not during offline discovery.
    #[serde(default)]
    pub is_default_branch: bool,
    /// Named reviews follow the local branch, including the owner's unpublished commits.
    pub detached_oid: Option<String>,
}

impl PrWorktreeMeta {
    /// Multiple PRs can share a live branch. Detached snapshots belong to one PR only.
    pub(super) fn same_checkout(&self, other: &Self) -> bool {
        self.repo == other.repo
            && self.head_ref_name == other.head_ref_name
            && self.is_cross_repository == other.is_cross_repository
            && self.detached_oid == other.detached_oid
            && (self.detached_oid.is_none() || self.pr == other.pr)
    }

    pub(super) fn local_branch(&self) -> Option<&str> {
        self.detached_oid
            .is_none()
            .then_some(self.head_ref_name.as_str())
    }
}

/// True when `branch` is a safe, plain Git branch name (`git check-ref-format` subset).
pub fn valid_git_ref_name(branch: &str) -> bool {
    !branch.is_empty()
        && branch != "HEAD"
        && !branch.starts_with('-')
        && !branch.ends_with('.')
        && !branch.contains("..")
        && !branch.contains("@{")
        && !branch
            .chars()
            .any(|c| c < ' ' || c == '\u{7f}' || " ~^:?*[\\".contains(c))
        && branch
            .split('/')
            .all(|part| !part.is_empty() && !part.starts_with('.') && !part.ends_with(".lock"))
}

fn read_metadata(path: &Path) -> Option<String> {
    const MAX_BYTES: u64 = 16 * 1024;
    if !std::fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    std::fs::File::open(path)
        .ok()?
        .take(MAX_BYTES + 1)
        .read_to_string(&mut text)
        .ok()?;
    (text.len() as u64 <= MAX_BYTES).then_some(text)
}

/// The worktree's own gitdir (e.g. `<common>/worktrees/<name>`), read directly from `<workspace>/.git`
/// without spawning git.
pub fn worktree_git_dir(workspace: &Path) -> Option<PathBuf> {
    let dot_git = workspace.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = read_metadata(&dot_git)?;
    let raw = text.lines().next()?.strip_prefix("gitdir:")?.trim();
    if raw.is_empty() {
        return None;
    }
    let dir = Path::new(raw);
    Some(if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        workspace.join(dir)
    })
}

pub(super) fn valid_oid(oid: &str) -> bool {
    matches!(oid.len(), 40 | 64) && oid.bytes().all(|b| b.is_ascii_hexdigit())
}

/// A branch switch or a different detached commit invalidates this association. Check the
/// worktree's own HEAD here so a discovery scan does not need a Git process per worktree.
pub fn read_pr_meta(workspace: &Path) -> Option<PrWorktreeMeta> {
    let dir = worktree_git_dir(workspace)?;
    let text = read_metadata(&dir.join(FILE))?;
    let meta: PrWorktreeMeta = serde_json::from_str(&text).ok()?;
    if !super::fields::valid_pr_number(meta.pr)
        || !valid_git_ref_name(&meta.head_ref_name)
        || super::github::name(&meta.repo).as_ref() != Some(&meta.repo)
    {
        return None;
    }

    let head = read_metadata(&dir.join("HEAD"))?;
    let matches = match &meta.detached_oid {
        Some(oid) => valid_oid(oid) && head.trim_end() == oid,
        None => {
            !meta.is_cross_repository
                && head.trim_end() == format!("ref: refs/heads/{}", meta.head_ref_name)
        }
    };
    matches.then_some(meta)
}

pub fn write_pr_meta(workspace: &Path, meta: &PrWorktreeMeta) -> Result<(), String> {
    let git_dir = worktree_git_dir(workspace)
        .ok_or_else(|| format!("cannot find gitdir for {}", workspace.display()))?;
    let text = serde_json::to_string(meta).map_err(|e| e.to_string())? + "\n";
    crate::paths::write_atomic(&git_dir.join(FILE), &text)
        .map_err(|e| format!("cannot write PR worktree metadata: {e}"))
}
