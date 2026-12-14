//! Metadata stored in a detached PR worktree's gitdir so Swarm correlates it with its PR branch
//! (`headRefName`) without colliding with local branches.

use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::{Path, PathBuf};

const FILE: &str = "swarm-pr.json";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PrWorktreeMeta {
    pub pr: u64,
    pub head_ref_name: String,
    #[serde(default)]
    pub is_cross_repository: bool,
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

pub fn read_pr_meta(workspace: &Path) -> Option<PrWorktreeMeta> {
    let path = worktree_git_dir(workspace)?.join(FILE);
    let text = read_metadata(&path)?;
    let meta: PrWorktreeMeta = serde_json::from_str(&text).ok()?;
    (super::fields::valid_pr_number(meta.pr) && valid_git_ref_name(&meta.head_ref_name))
        .then_some(meta)
}

pub fn write_pr_meta(workspace: &Path, meta: &PrWorktreeMeta) -> Result<(), String> {
    let git_dir = worktree_git_dir(workspace)
        .ok_or_else(|| format!("cannot find gitdir for {}", workspace.display()))?;
    let text = serde_json::to_string(meta).map_err(|e| e.to_string())? + "\n";
    crate::paths::write_atomic(&git_dir.join(FILE), &text)
        .map_err(|e| format!("cannot write PR worktree metadata: {e}"))
}
