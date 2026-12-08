//! The trusted clone of the Flow project: a full git clone and its `origin`, and git's own rule
//! for the base branch name.

use std::{
    path::Path,
    process::{Command, Stdio},
    time::Instant,
};

/// Run `/usr/bin/git` with no owner or system git config and a deadline; its trimmed stdout on
/// success.
fn git(folder: Option<&Path>, args: &[&str], deadline: Instant) -> Option<String> {
    let mut command = Command::new("/usr/bin/git");
    if let Some(folder) = folder {
        command.arg("-C").arg(folder);
    }
    command
        .args(args)
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .stdin(Stdio::null())
        .stderr(Stdio::null());

    let (status, stdout) = crate::group::output_until(&mut command, deadline, 64 * 1024).ok()?;
    status
        .success()
        .then(|| String::from_utf8_lossy(&stdout).trim().to_owned())
}

/// The `owner/repo` of a full git clone's `origin`.
pub(crate) fn clone_origin(folder: &Path, deadline: Instant) -> Result<String, &'static str> {
    if !folder.is_absolute() || !folder.is_dir() {
        return Err("not a folder");
    }
    let git = |args: &[&str]| git(Some(folder), args, deadline);
    if git(&["rev-parse", "--is-shallow-repository"]).as_deref() != Some("false") {
        return Err("not a full git clone");
    }
    let url = git(&["remote", "get-url", "origin"]).ok_or("the clone has no remote origin")?;
    repo_name(&url).ok_or("origin is not an owner/repo address")
}

/// A branch name that git takes: `git check-ref-format --branch`, which owns the rule and refuses
/// `HEAD`, and no leading `-`. It runs in `/`, outside any repository, so `@{-1}` names no branch,
/// and git must print the name back unchanged.
pub(crate) fn branch_name(name: &str, deadline: Instant) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && git(
            Some(Path::new("/")),
            &["check-ref-format", "--branch", name],
            deadline,
        )
        .is_some_and(|printed| printed == name)
}

/// `owner/repo` from a git remote address such as `git@github.com:owner/repo.git`.
pub(crate) fn repo_name(url: &str) -> Option<String> {
    let url = url.trim_end_matches('/');
    let path = url.strip_suffix(".git").unwrap_or(url);
    let mut parts = path.rsplit(['/', ':']);
    let repo = parts.next()?;
    let owner = parts.next()?;
    owner_repo(owner, repo)
}

/// `owner/repo` when both parts are GitHub-safe names: letters, digits, `-`, `_` and `.`, and
/// not `.` or `..`. flow-wrap's GitHub remote reader uses the same rule.
pub fn owner_repo(owner: &str, repo: &str) -> Option<String> {
    let valid = |part: &str| {
        !matches!(part, "" | "." | "..")
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    (valid(owner) && valid(repo)).then(|| format!("{owner}/{repo}"))
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    #[test]
    fn repo_name_reads_the_common_remote_forms() {
        for url in [
            "git@github.com:owner/repo.git",
            "https://github.com/owner/repo",
            "ssh://git@github.com/owner/repo.git/",
        ] {
            assert_eq!(
                super::repo_name(url).as_deref(),
                Some("owner/repo"),
                "{url}"
            );
        }
        assert_eq!(super::repo_name("repo"), None);
        assert_eq!(super::repo_name("https://github.com/owner/.."), None);
    }

    #[test]
    fn branch_name_follows_git() {
        let deadline = Instant::now() + Duration::from_secs(10);
        assert!(super::branch_name("main", deadline));
        assert!(super::branch_name("release/2026-12", deadline));

        for name in [
            "",
            "-x",
            "bad branch",
            "a.lock",
            "release/",
            "a//b",
            ".hidden",
            "x@{1}",
            "@{-1}",
            "HEAD",
        ] {
            assert!(!super::branch_name(name, deadline), "{name}");
        }
    }
}
