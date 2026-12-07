//! The owner's GitHub login, used outside the box: the push token, the push access to a GitHub
//! repo, and the owner's fork (owner decision m16).

use super::{FORK_REMOTE, succeeded};
use crate::{
    commands::stop_signalled,
    start_env::{GH_CONFIG_DIR, XDG_CONFIG_HOME, gh_env},
};
use paperclip_flow::{group, runfile};
use std::{
    ffi::OsString,
    fs::{self, DirBuilder},
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Command,
    time::Instant,
};

/// The start of a github.com https URL, the only place whose push gets the token.
pub(crate) const GITHUB_HTTPS: &str = "https://github.com/";
const MAX_GH_TOKEN: u64 = 4096;
/// `gh api` prints `true` or `false`; `gh repo fork` prints a line or two.
const MAX_GH_OUTPUT: u64 = 4096;

/// Whether the push to `url` reads git's https login for github.com.
pub(crate) fn is_github_https(url: &str) -> bool {
    url.get(..GITHUB_HTTPS.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(GITHUB_HTTPS))
}

/// The `owner/repo` of a github.com remote URL, in its https, ssh or scp form; none for any
/// other host or form.
pub(crate) fn github_repo(url: &str) -> Option<String> {
    let lower = url.to_ascii_lowercase();
    let rest = [GITHUB_HTTPS, "ssh://git@github.com/", "git@github.com:"]
        .iter()
        .find_map(|start| lower.starts_with(start).then(|| &url[start.len()..]))?;
    let rest = rest.trim_end_matches('/');
    let rest = rest.strip_suffix(".git").unwrap_or(rest);

    let (owner, repo) = rest.split_once('/')?;
    let name = |part: &str| {
        !part.is_empty()
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.'))
    };
    (name(owner) && name(repo) && repo != "." && repo != "..").then(|| format!("{owner}/{repo}"))
}

/// gh with only the names `env` holds, outside the box.
fn gh(env: &[(&str, OsString)]) -> Command {
    let mut gh = Command::new("gh");
    gh.env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)));
    gh
}

/// A gh config folder whose one login is the push's token, so a gh call uses the same login as
/// the push (owner decision m16). It lies in the push's own temp folder, which the agent profile
/// does not reach, so the token is in no start environment; the folder goes when this drops.
pub(crate) struct GhLogin {
    dir: PathBuf,
}

impl GhLogin {
    /// `token` holds only the characters of a GitHub token (boundary::Push::github_token).
    pub(crate) fn new(token: &str, tmp: &Path) -> io::Result<Self> {
        let dir = tmp.join("gh");
        DirBuilder::new().mode(0o700).create(&dir)?;
        let login = Self { dir };
        let hosts = format!("github.com:\n    oauth_token: {token}\n    git_protocol: https\n");
        runfile::new_file(&login.dir.join("hosts.yml"))?.write_all(hosts.as_bytes())?;
        Ok(login)
    }

    /// gh's environment with this login and no config folder of the owner's.
    pub(crate) fn env(&self) -> Vec<(&'static str, OsString)> {
        let mut env: Vec<_> = gh_env()
            .into_iter()
            .filter(|(name, _)| *name != GH_CONFIG_DIR && *name != XDG_CONFIG_HOME)
            .collect();
        env.push((GH_CONFIG_DIR, self.dir.clone().into()));
        env
    }
}

impl Drop for GhLogin {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Whether the gh login in `env` may push to the github.com repo `owner/repo`, asked outside the
/// box (owner decision m16). No gh, no login, a slow answer or any other answer than `true`
/// count as no access.
pub(crate) fn push_access(repo: &str, env: &[(&str, OsString)], deadline: Instant) -> bool {
    let mut command = gh(env);
    command.args(["api", &format!("repos/{repo}"), "--jq", ".permissions.push"]);
    matches!(
        group::output_until_stopped(&mut command, deadline, MAX_GH_OUTPUT, &stop_signalled),
        Ok((status, output)) if status.success() && output.trim_ascii() == b"true"
    )
}

/// Make the owner's fork of the trusted clone's GitHub repo with the gh login in `env`, and add
/// it as FORK_REMOTE; only the owner's approval runs this (owner decision m16).
pub(crate) fn add_fork_remote(
    trusted: &Path,
    env: &[(&str, OsString)],
    deadline: Instant,
) -> io::Result<()> {
    let mut command = gh(env);
    command
        .current_dir(trusted)
        .args(["repo", "fork", "--remote", "--remote-name", FORK_REMOTE])
        .env("GH_PROMPT_DISABLED", "1");
    let run = group::output_until_stopped(&mut command, deadline, MAX_GH_OUTPUT, &stop_signalled);
    succeeded(run, "gh repo fork").map(drop)
}

/// The owner's github.com token, as `gh auth token` prints it, read outside the box with only
/// the names that gh needs. No gh, no login, a slow or a long answer give none.
pub(crate) fn gh_token(env: &[(&str, OsString)], deadline: Instant) -> Option<String> {
    let mut command = gh(env);
    command.args(["auth", "token", "--hostname", "github.com"]);
    match group::output_until_stopped(&mut command, deadline, MAX_GH_TOKEN, &stop_signalled) {
        Ok((status, output)) if status.success() => String::from_utf8(output)
            .ok()
            .map(|token| token.trim().to_owned())
            .filter(|token| !token.is_empty()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn github_remotes_name_their_repo() {
        for (url, repo) in [
            ("https://github.com/o/r.git", Some("o/r")),
            ("https://GitHub.com/o/r", Some("o/r")),
            ("git@github.com:o/r.git", Some("o/r")),
            ("ssh://git@github.com/o-1/r.x.git", Some("o-1/r.x")),
            ("https://gitlab.com/o/r.git", None),
            ("https://github.com/o/r/extra", None),
            ("git://127.0.0.1:9/o/r.git", None),
        ] {
            assert_eq!(github_repo(url).as_deref(), repo, "{url}");
        }
    }
}
