//! Whether the app's Delete may remove a workspace.
use super::*;
use crate::view::pr_meta::{PrWorktreeMeta, read_pr_meta};

pub fn can_delete(project: &Project, workspace: &Workspace) -> bool {
    project.id.starts_with("repository:")
        && workspace.path != project.path
        && project.main_path.as_deref() != Some(&workspace.path)
        && !workspace.missing
        && !workspace.removed
}

/// Why the app's Delete must keep this worktree, or None.
pub fn removal_blocker(path: &str) -> Result<Option<String>> {
    // ADR 0183: `swarm todo` keeps tmp/ out of git status, so open asks need their own check.
    if let Some(why) = crate::task::open_asks(std::path::Path::new(path)) {
        return Ok(Some(format!(
            "This worktree cannot be removed, because {why}."
        )));
    }

    if !check_git(path, &["status", "--porcelain"])?.is_empty() {
        return Ok(Some(
            "This worktree has uncommitted changes. Commit or discard them before removing it."
                .into(),
        ));
    }

    // ADR 0135: swarm lands a task into the local default branch without a push.
    if let Some(default) = crate::task::default_branch(std::path::Path::new(path))
        && git(
            path,
            &[
                "merge-base",
                "--is-ancestor",
                "HEAD",
                &format!("refs/heads/{default}"),
            ],
        )?
        .status
        .success()
    {
        return Ok(None);
    }

    let upstream = git(path, &["rev-parse", "--verify", "@{upstream}"])?;

    if upstream.status.success() {
        let count = check_git(path, &["rev-list", "--count", "@{upstream}..HEAD"])?;
        let count: u64 = count.parse().map_err(|_| {
            Error::Failed("Git could not check this workspace for unpushed commits.".into())
        })?;

        if count > 0 {
            return Ok(Some(
                "This worktree has unpushed commits. Push them before removing it.".into(),
            ));
        }
    } else if !check_git(path, &["log", "--oneline", "HEAD", "--not", "--remotes"])?.is_empty() {
        // A PR fetch can leave the published commit only in FETCH_HEAD, not in --remotes.
        if let Some(meta) = read_pr_meta(Path::new(path))
            && let Some(oid) = &meta.detached_oid
        {
            if published_snapshot(path, &meta, oid).unwrap_or(false) {
                return Ok(None);
            }
            return Ok(Some(format!(
                "Swarm could not verify this worktree against PR #{} on GitHub. Check for unpushed commits and confirm GitHub access before retrying.",
                meta.pr
            )));
        }
        return Ok(Some(
            "This worktree has unpushed commits and no upstream. Push them before removing it."
                .into(),
        ));
    }

    Ok(None)
}

fn published_snapshot(path: &str, meta: &PrWorktreeMeta, oid: &str) -> Result<bool> {
    let deadline = Instant::now() + GIT_TIMEOUT;
    if github_origin_until(path, deadline)? != meta.repo {
        return Ok(false);
    }
    let pr = pr::pr_details(path, &meta.repo, meta.pr, deadline)?;
    let url = format!("https://github.com/{}/pull/{}", meta.repo, meta.pr);
    if pr["url"]
        .as_str()
        .is_none_or(|s| !s.eq_ignore_ascii_case(&url))
        || pr["headRefName"] != meta.head_ref_name
        || pr["isCrossRepository"] != meta.is_cross_repository
        || pr["headRefOid"] != oid
    {
        return Ok(false);
    }

    // The network read can outlast a commit, a new owner ask, or a switch of origin.
    let status = git_until(
        path,
        &[
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--ignore-submodules=none",
        ],
        deadline,
    )?;
    let workspace = Path::new(path);
    Ok(output(status)?.is_empty()
        && crate::task::open_asks(workspace).is_none()
        && github_origin_until(path, deadline)? == meta.repo
        && read_pr_meta(workspace).as_ref() == Some(meta))
}
