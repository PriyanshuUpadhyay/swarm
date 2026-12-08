//! Whether the app's Delete may remove a workspace.
use super::*;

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
        return Ok(Some(
            "This worktree has unpushed commits and no upstream. Push them before removing it."
                .into(),
        ));
    }

    Ok(None)
}
