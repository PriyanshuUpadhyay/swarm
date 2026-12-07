//! The trusted clone of the Flow project: a full git clone and its `origin`.

use std::{
    path::Path,
    process::{Command, Stdio},
};

/// The `owner/repo` of a full git clone's `origin`, read with no owner or system git config.
pub(crate) fn clone_origin(folder: &Path) -> Result<String, &'static str> {
    let git = |args: &[&str]| {
        let output = Command::new("/usr/bin/git")
            .arg("-C")
            .arg(folder)
            .args(args)
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        output
            .status
            .success()
            .then(|| String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };

    if !folder.is_absolute() || !folder.is_dir() {
        return Err("not a folder");
    }
    if git(&["rev-parse", "--is-shallow-repository"]).as_deref() != Some("false") {
        return Err("not a full git clone");
    }
    let url = git(&["remote", "get-url", "origin"]).ok_or("the clone has no remote origin")?;
    repo_name(&url).ok_or("origin is not an owner/repo address")
}

/// `owner/repo` from a git remote address such as `git@github.com:owner/repo.git`.
pub(crate) fn repo_name(url: &str) -> Option<String> {
    let url = url.trim_end_matches('/');
    let path = url.strip_suffix(".git").unwrap_or(url);
    let mut parts = path.rsplit(['/', ':']);
    let repo = parts.next()?;
    let owner = parts.next()?;
    let valid = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    (valid(owner) && valid(repo)).then(|| format!("{owner}/{repo}"))
}

#[cfg(test)]
mod tests {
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
    }
}
