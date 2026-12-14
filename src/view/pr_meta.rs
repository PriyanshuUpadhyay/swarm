//! Metadata stored in a detached PR worktree's gitdir so Swarm correlates it with its PR branch
//! (`headRefName`) without colliding with local branches.

use serde::{Deserialize, Serialize};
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

/// The worktree's own gitdir (e.g. `<common>/worktrees/<name>`), read directly from `<workspace>/.git`
/// without spawning git.
pub fn worktree_git_dir(workspace: &Path) -> Option<PathBuf> {
    let dot_git = workspace.join(".git");
    if dot_git.is_dir() {
        return Some(dot_git);
    }
    let text = std::fs::read_to_string(&dot_git).ok()?;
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
    let text = std::fs::read_to_string(path).ok()?;
    let meta: PrWorktreeMeta = serde_json::from_str(&text).ok()?;
    (meta.pr > 0 && valid_git_ref_name(&meta.head_ref_name)).then_some(meta)
}

pub fn write_pr_meta(workspace: &Path, meta: &PrWorktreeMeta) -> Result<(), String> {
    let git_dir = worktree_git_dir(workspace)
        .ok_or_else(|| format!("cannot find gitdir for {}", workspace.display()))?;
    let text = serde_json::to_string(meta).map_err(|e| e.to_string())? + "\n";
    crate::paths::write_atomic(&git_dir.join(FILE), &text)
        .map_err(|e| format!("cannot write PR worktree metadata: {e}"))
}
