//! git outside the box (owner decisions m13 and m15). It runs only in Paperclip's work folder, the
//! trusted clone that only swarm writes, with swarm's fixed config, and it reads the agent's work
//! only from a bundle file. It never runs in the agent's copy after the agent has started.

use super::{
    commands::{TOKEN_FD, stop_signalled},
    publish::hidden,
    start_env::{XDG_CONFIG_HOME, setting},
};
use paperclip_flow::group;
use std::{
    ffi::{OsStr, OsString},
    fs::File,
    io::{self, Read},
    os::unix::fs::OpenOptionsExt,
    path::{Path, PathBuf},
    process::{Command, ExitStatus},
    sync::OnceLock,
    time::{Duration, Instant},
};

#[path = "ci_places.rs"]
mod ci_places;
#[path = "github.rs"]
mod github;
pub(super) use ci_places::is_ci_file;
pub(super) use github::{
    GhLogin, add_fork_remote, gh_token, github_repo, is_github_https, push_access,
};

const GIT: &str = "/usr/bin/git";
/// The ref in the trusted clone that receives a run's work.
pub(super) const RUN_REF_PREFIX: &str = "refs/flow/";
/// The branch on the remote that the fixed push writes: `flow/<run_id>`, never another one.
const PUSH_BRANCH_PREFIX: &str = "refs/heads/flow/";
/// The remote of the trusted clone that the fixed push uses.
pub(super) const REMOTE: &str = "origin";
/// The remote of the owner's fork, which an approval pushes to when the owner's GitHub login
/// has no push access to REMOTE (owner decision m16).
pub(super) const FORK_REMOTE: &str = "flow";
const FIND_TIMEOUT: Duration = Duration::from_secs(5);
/// A git command here prints at most a commit ID or a remote URL.
const MAX_OUTPUT: u64 = 4096;
/// The list of the files that a run's commits change.
const MAX_CHANGED: u64 = 4 << 20;
/// The git identity of a run when the owner's global config has no usable one.
const NAME: &str = "swarm flow";
const EMAIL: &str = "flow@swarm.invalid";
/// One read of a key of the owner's global git config.
const IDENTITY_TIMEOUT: Duration = Duration::from_secs(2);
/// The longest name or email that a run takes from the owner's config.
const MAX_IDENTITY: usize = 256;
/// The first line of a git bundle file.
const BUNDLE_HEADERS: [&[u8]; 2] = [b"# v2 git bundle\n", b"# v3 git bundle\n"];
/// What a git command outside the box may do beyond swarm's fixed config.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Use {
    /// Read or copy the trusted clone, whose objects are trusted.
    Trusted,
    /// Take objects that the agent made: every object is checked.
    Untrusted,
    /// The push: every object is checked, and with a token git's https login for github.com
    /// reads it from TOKEN_FD.
    Push { token: bool },
}

/// git's https login for github.com: the token that only the push gets, from its descriptor.
fn token_helper() -> String {
    format!(
        "!f() {{ test \"$1\" = get || exit 0; echo username=x-access-token; cat <&{TOKEN_FD}; }}; f"
    )
}

/// swarm's fixed git config, as the environment of a git command: no owner or system config, so
/// no owner hook such as a global `hook.<name>.command`, no repo hook, and no prompt. The
/// `GIT_CONFIG_COUNT` settings beat the repo's own.
pub(super) fn fixed_config(purpose: Use) -> Vec<(String, String)> {
    let mut settings = vec![
        ("core.hooksPath".to_owned(), "/dev/null".to_owned()),
        ("core.fsmonitor".into(), "false".into()),
    ];
    if purpose != Use::Trusted {
        for key in [
            "transfer.fsckObjects",
            "fetch.fsckObjects",
            "receive.fsckObjects",
        ] {
            settings.push((key.into(), "true".into()));
        }
    }

    if let Use::Push { token } = purpose {
        settings.push(("push.recurseSubmodules".into(), "no".into()));
        settings.push(("push.followTags".into(), "false".into()));
        if token {
            // An empty helper first clears the helpers of the repo's own config.
            let key = format!(
                "credential.{}.helper",
                github::GITHUB_HTTPS.trim_end_matches('/')
            );
            settings.push((key.clone(), String::new()));
            settings.push((key, token_helper()));
        }
    }

    let mut env = vec![
        ("GIT_CONFIG_GLOBAL".to_owned(), "/dev/null".to_owned()),
        ("GIT_CONFIG_NOSYSTEM".into(), "1".into()),
        ("GIT_TERMINAL_PROMPT".into(), "0".into()),
        ("GIT_CONFIG_COUNT".into(), settings.len().to_string()),
    ];
    for (index, (key, value)) in settings.into_iter().enumerate() {
        env.push((format!("GIT_CONFIG_KEY_{index}"), key));
        env.push((format!("GIT_CONFIG_VALUE_{index}"), value));
    }
    env
}

/// git's own program, as the `/usr/bin/git` shim finds it with xcrun; else the shim. The shim
/// runs xcrun at each start, which in a box with a new temp folder takes about a second.
pub(super) fn program() -> &'static Path {
    static FOUND: OnceLock<PathBuf> = OnceLock::new();
    FOUND.get_or_init(|| {
        let mut find = Command::new("/usr/bin/xcrun");
        find.args(["--find", "git"]);
        let found = group::output_until(&mut find, Instant::now() + FIND_TIMEOUT, MAX_OUTPUT);
        found
            .ok()
            .filter(|(status, _)| status.success())
            .and_then(|(_, path)| String::from_utf8(path).ok())
            .map(|path| PathBuf::from(path.trim()))
            .filter(|path| path.is_absolute())
            .unwrap_or_else(|| PathBuf::from(GIT))
    })
}

/// The author and committer of the agent's commits and of the bundle step's commit (owner
/// decision m22): the owner's global `user.name` and `user.email`, read outside the box, because
/// the agent's git cannot read the owner's config. When either one is unset, empty, unreadable,
/// longer than MAX_IDENTITY bytes or holds a `hidden` character, both are swarm's identity.
pub(super) fn identity(owner_home: &Path) -> [(&'static str, String); 4] {
    let read = |key| owner_config(owner_home, key);
    let (name, email) = match (read("user.name"), read("user.email")) {
        (Some(name), Some(email)) => (name, email),
        _ => (NAME.to_owned(), EMAIL.to_owned()),
    };
    [
        ("GIT_AUTHOR_NAME", name.clone()),
        ("GIT_COMMITTER_NAME", name),
        ("GIT_AUTHOR_EMAIL", email.clone()),
        ("GIT_COMMITTER_EMAIL", email),
    ]
}

/// A key of the owner's global git config only: no system config, and no repo config, as it runs
/// in `/`.
fn owner_config(home: &Path, key: &str) -> Option<String> {
    let mut command = Command::new(program());
    command
        .current_dir("/")
        .args(["config", "--global", "--get", key])
        .env_clear()
        .env("HOME", home)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(config) = setting(XDG_CONFIG_HOME) {
        command.env(XDG_CONFIG_HOME, config);
    }

    let run = group::output_until(&mut command, Instant::now() + IDENTITY_TIMEOUT, MAX_OUTPUT);
    one_value(run, "git config of the owner's identity")
        .ok()
        .flatten()
        .filter(|value| {
            !value.is_empty() && value.len() <= MAX_IDENTITY && !value.chars().any(hidden)
        })
}

/// Run git in `dir` with the fixed config and nothing else from flow-wrap's environment.
fn git<I: AsRef<OsStr>>(
    dir: &Path,
    args: impl IntoIterator<Item = I>,
    purpose: Use,
    deadline: Instant,
    max: u64,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    let mut command = Command::new(program());
    command
        .current_dir(dir)
        .args(args)
        .env_clear()
        .envs(fixed_config(purpose));
    group::output_until_stopped(&mut command, deadline, max, &stop_signalled)
}

fn succeeded(run: io::Result<(ExitStatus, Vec<u8>)>, what: &str) -> io::Result<Vec<u8>> {
    match run? {
        (status, output) if status.success() => Ok(output),
        (status, _) => Err(io::Error::other(format!("{what} failed ({status})"))),
    }
}

/// The trimmed output of a git command that exits 1 for "none": a repo with no commit, or a
/// key that is not set. Any other failure, such as a repo or a config that git cannot read, is
/// an error.
fn one_value(run: io::Result<(ExitStatus, Vec<u8>)>, what: &str) -> io::Result<Option<String>> {
    let (status, output) = run?;
    match status.code() {
        Some(0) => {
            let value = String::from_utf8(output).map_err(io::Error::other)?;
            Ok(Some(value.trim().to_owned()))
        }
        Some(1) => Ok(None),
        _ => Err(io::Error::other(format!("{what} failed ({status})"))),
    }
}

/// The commit that HEAD names, or none in a repo with no commit yet.
pub(super) fn head(repo: &Path, deadline: Instant) -> io::Result<Option<String>> {
    let args = ["rev-parse", "-q", "--verify", "HEAD^{commit}"];
    one_value(
        git(repo, args, Use::Trusted, deadline, MAX_OUTPUT),
        "git rev-parse HEAD",
    )
}

/// Copy the trusted clone to `copy` through git's own transport, so the copy shares no object
/// file with it. The trusted clone's objects are not checked again.
pub(super) fn clone(trusted: &Path, copy: &Path, deadline: Instant) -> io::Result<()> {
    let args = [
        OsStr::new("clone"),
        OsStr::new("-q"),
        OsStr::new("--no-local"),
        OsStr::new("--no-hardlinks"),
        OsStr::new("--"),
        trusted.as_os_str(),
        copy.as_os_str(),
    ];
    let parent = copy.parent().unwrap_or(copy);
    let run = git(parent, args, Use::Trusted, deadline, MAX_OUTPUT);
    succeeded(run, "git clone").map(drop)
}

/// Whether `bundle` is a regular file, not a link, that starts with a git bundle header. git
/// fetch takes a path that is no bundle as a repo, and would follow a `gitdir:` line in it.
pub(super) fn is_bundle(bundle: &Path) -> bool {
    let Ok(mut file) = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(bundle)
    else {
        return false;
    };
    if !file.metadata().is_ok_and(|meta| meta.is_file()) {
        return false;
    }

    let mut first = [0; BUNDLE_HEADERS[0].len()];
    file.read_exact(&mut first).is_ok() && BUNDLE_HEADERS.contains(&&first[..])
}

/// Fetch the bundle's HEAD into `refs/flow/<run_id>` of the trusted clone, never into its
/// checked-out branch. `fetch.fsckObjects` checks every object first, so an object that git
/// would refuse stops the fetch. No submodule of the trusted clone is fetched: that fetch would
/// follow the agent's gitlinks to their remotes.
pub(super) fn fetch(
    trusted: &Path,
    bundle: &Path,
    run_id: &str,
    deadline: Instant,
) -> io::Result<()> {
    let refspec = format!("HEAD:{RUN_REF_PREFIX}{run_id}");
    let args = [
        OsStr::new("fetch"),
        OsStr::new("-q"),
        OsStr::new("--no-write-fetch-head"),
        OsStr::new("--no-recurse-submodules"),
        bundle.as_os_str(),
        OsStr::new(&refspec),
    ];
    let run = git(trusted, args, Use::Untrusted, deadline, MAX_OUTPUT);
    succeeded(run, "git fetch of the bundle").map(drop)
}

/// The paths that the run's commits change against `base`, the commit that the copy started
/// from, as git names them. With no base, every path of the run's commit is new. Renames count
/// as a removal and an addition, so both names are listed.
pub(super) fn changed_paths(
    trusted: &Path,
    base: Option<&str>,
    run_id: &str,
    deadline: Instant,
) -> io::Result<Vec<String>> {
    let run_ref = format!("{RUN_REF_PREFIX}{run_id}");

    let args: Vec<&str> = match base {
        Some(base) => vec![
            "diff",
            "--name-only",
            "-z",
            "--no-renames",
            base,
            &run_ref,
            "--",
        ],
        None => vec!["ls-tree", "-r", "-z", "--name-only", &run_ref],
    };

    let output = succeeded(
        git(trusted, args, Use::Trusted, deadline, MAX_CHANGED),
        "git diff of the run's commits",
    )?;

    Ok(output
        .split(|byte| *byte == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}

/// The URL of a remote of the trusted clone, as its config names it, or none when it has no
/// such remote. A config that git cannot read is an error, not "no remote".
pub(super) fn remote_url(
    trusted: &Path,
    remote: &str,
    deadline: Instant,
) -> io::Result<Option<String>> {
    let key = format!("remote.{remote}.url");
    let run = git(
        trusted,
        ["config", "--get", &key],
        Use::Trusted,
        deadline,
        MAX_OUTPUT,
    );
    one_value(run, "git config of the remote")
}

/// The fixed push (owner decision m15): the run's ref to `flow/<run_id>` on `remote`, never
/// another ref and never forced. The caller starts it in the publish profile.
pub(super) fn push_args(run_id: &str, remote: &str) -> [OsString; 6] {
    [
        program().into(),
        "push".into(),
        "-q".into(),
        "--no-verify".into(),
        remote.into(),
        format!("{RUN_REF_PREFIX}{run_id}:{PUSH_BRANCH_PREFIX}{run_id}").into(),
    ]
}

/// Remove `refs/flow/<run_id>` from the trusted clone, when the owner refuses its push.
pub(super) fn delete_run_ref(trusted: &Path, run_id: &str, deadline: Instant) -> io::Result<()> {
    let run_ref = format!("{RUN_REF_PREFIX}{run_id}");
    let run = git(
        trusted,
        ["update-ref", "-d", &run_ref],
        Use::Trusted,
        deadline,
        MAX_OUTPUT,
    );
    succeeded(run, "git update-ref").map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::tests::TestState;
    use std::os::unix::fs::symlink;

    #[test]
    fn only_a_bundle_file_is_fetched() {
        let state = TestState::new();
        let repo = state.0.join("repo");
        paperclip_flow::scratch_git::git(&state.0, &["init", "-q", "repo"]).unwrap();
        paperclip_flow::scratch_git::commit_file(&repo, "a", b"a").unwrap();
        let real = state.0.join("real.bundle");
        let real_text = real.to_str().unwrap();
        paperclip_flow::scratch_git::git(&repo, &["bundle", "create", "-q", real_text, "HEAD"])
            .unwrap();

        // git fetch would take this file as a repo and follow its `gitdir:` line.
        let gitdir = state.0.join("gitdir.bundle");
        std::fs::write(&gitdir, format!("gitdir: {}/.git\n", repo.display())).unwrap();
        let link = state.0.join("link.bundle");
        symlink(&real, &link).unwrap();

        assert!(is_bundle(&real));
        assert!(!is_bundle(&gitdir));
        assert!(!is_bundle(&link));
    }
}
