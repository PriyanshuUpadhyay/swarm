//! git outside the box (owner decisions m13 and m15). It runs only in Paperclip's work folder, the
//! trusted clone that only swarm writes, with swarm's fixed config, and it reads the agent's work
//! only from a bundle file. It never runs in the agent's copy after the agent has started.

use super::{
    commands::{TOKEN_FD, stop_signalled},
    start_env::{HOME, XDG_CONFIG_HOME, setting},
    text::hidden,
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
/// The git identity of a run when the owner's git config has no usable one.
const NAME: &str = "swarm flow";
const EMAIL: &str = "flow@swarm.invalid";
/// One read of a key of the owner's git config.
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
/// decision m22).
pub(super) struct Identity {
    name: String,
    email: String,
}

impl Identity {
    /// The `GIT_*` names that give git the identity, because the agent's git cannot read the
    /// owner's config.
    pub(super) fn env(&self) -> [(&'static str, &str); 4] {
        [
            ("GIT_AUTHOR_NAME", &self.name),
            ("GIT_COMMITTER_NAME", &self.name),
            ("GIT_AUTHOR_EMAIL", &self.email),
            ("GIT_COMMITTER_EMAIL", &self.email),
        ]
    }
}

/// The `user.name` and `user.email` that the owner's git uses to commit in the trusted clone,
/// read outside the box before the agent starts. When either one is unset, unreadable or not
/// `usable`, both are swarm's identity, and one line names the cause.
pub(super) fn identity(owner_home: &Path, trusted: &Path) -> Identity {
    let read = |key| owner_config(owner_home, trusted, key);
    let owner = read("user.name").and_then(|name| {
        Ok(Identity {
            name,
            email: read("user.email")?,
        })
    });
    owner.unwrap_or_else(|cause| {
        eprintln!("flow-wrap: commits use {NAME} <{EMAIL}>, because {cause}");
        Identity {
            name: NAME.to_owned(),
            email: EMAIL.to_owned(),
        }
    })
}

/// A key as `git config --get` reads it in the trusted clone: the owner's `~/.gitconfig` and
/// `$XDG_CONFIG_HOME/git/config` with their `include.path` and `includeIf` sections, and the
/// clone's own config, but no system config. It runs outside the box, because only swarm writes
/// the trusted clone, never the agent, and `git config --get` runs no hook or other program.
fn owner_config(home: &Path, trusted: &Path, key: &str) -> Result<String, String> {
    let mut command = Command::new(program());
    command
        .current_dir(trusted)
        .args(["config", "--get", key])
        .env_clear()
        .env(HOME, home)
        .env("GIT_CONFIG_NOSYSTEM", "1");
    if let Some(config) = setting(XDG_CONFIG_HOME) {
        command.env(XDG_CONFIG_HOME, config);
    }

    let run = group::output_until(&mut command, Instant::now() + IDENTITY_TIMEOUT, MAX_OUTPUT);
    match one_value(run, "git config") {
        Ok(Some(value)) => usable(&value)
            .map(|()| value)
            .map_err(|why| format!("{key} {why}")),
        Ok(None) => Err(format!("{key} is not set")),
        Err(error) => Err(format!("{key} could not be read ({error})")),
    }
}

/// A name or email that git takes and that a terminal shows as it is, or why not.
fn usable(value: &str) -> Result<(), &'static str> {
    if value.len() > MAX_IDENTITY {
        Err("is longer than 256 bytes")
    } else if value.chars().any(hidden) {
        Err("holds a control or format character")
    } else if !value.chars().any(char::is_alphanumeric) {
        // git strips characters such as `;`, `<` and `>` from the ends and refuses a commit
        // whose name has nothing left.
        Err("has no letter or digit")
    } else {
        Ok(())
    }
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

/// Hardening flags shared by every `git fetch` outside the box.
const FETCH_FLAGS: [&str; 3] = ["-q", "--no-write-fetch-head", "--no-recurse-submodules"];
/// Cap on recent `refs/flow/*` refs copied into a run clone so copy time and disk stay bounded.
const MAX_COPIED_FLOW_REFS: usize = 20;

/// Copy the trusted clone to `copy` through git's own transport, so the copy shares no object
/// file with it. Also copies up to `MAX_COPIED_FLOW_REFS` newest `refs/flow/*` into
/// `refs/remotes/flow/*` (best-effort) so later runs can inspect or build on earlier Flow
/// branches offline inside the box. The trusted clone's objects are not checked again.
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
    succeeded(run, "git clone")?;

    if let Err(error) = copy_recent_flow_refs(trusted, copy, deadline) {
        eprintln!("flow-wrap: could not copy prior flow refs ({error})");
    }
    Ok(())
}

fn copy_recent_flow_refs(trusted: &Path, copy: &Path, deadline: Instant) -> io::Result<()> {
    let count = format!("--count={MAX_COPIED_FLOW_REFS}");
    let list_args = [
        "for-each-ref",
        "--sort=-committerdate",
        count.as_str(),
        "--format=%(refname)",
        RUN_REF_PREFIX,
    ];
    let listed = succeeded(
        git(trusted, list_args, Use::Trusted, deadline, MAX_OUTPUT),
        "git for-each-ref of flow refs",
    )?;

    let listed = String::from_utf8_lossy(&listed);
    let refspecs: Vec<String> = listed
        .lines()
        .filter_map(|line| line.strip_prefix(RUN_REF_PREFIX))
        .filter(|name| !name.is_empty())
        .map(|name| format!("+{RUN_REF_PREFIX}{name}:refs/remotes/flow/{name}"))
        .collect();
    if refspecs.is_empty() {
        return Ok(());
    }

    let mut fetch_args: Vec<&OsStr> = vec![OsStr::new("fetch")];
    fetch_args.extend(FETCH_FLAGS.iter().map(OsStr::new));
    fetch_args.extend([
        OsStr::new("--no-tags"),
        OsStr::new("--"),
        trusted.as_os_str(),
    ]);
    fetch_args.extend(refspecs.iter().map(OsStr::new));

    let run = git(copy, fetch_args, Use::Trusted, deadline, MAX_OUTPUT);
    succeeded(run, "git fetch of flow refs").map(drop)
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
    let mut args: Vec<&OsStr> = vec![OsStr::new("fetch")];
    args.extend(FETCH_FLAGS.iter().map(OsStr::new));
    args.extend([bundle.as_os_str(), OsStr::new(&refspec)]);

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

    /// Owner decision m22: the identity is the one that the owner's git commits with in the
    /// trusted clone, also when an `includeIf` for the clone's folder sets it.
    #[test]
    fn identity_is_the_one_git_commits_with_in_the_clone() {
        let state = TestState::new();
        let root = std::fs::canonicalize(&state.0).unwrap();
        paperclip_flow::scratch_git::git(&root, &["init", "-q", "work"]).unwrap();
        let (home, work) = (root.join("home"), root.join("work"));
        std::fs::create_dir(&home).unwrap();
        std::fs::write(home.join("work.inc"), "[user]\n\temail = me@work.example\n").unwrap();
        let config = format!(
            "[user]\n\tname = Owner\n\temail = me@personal.example\n\
             [includeIf \"gitdir:{}/\"]\n\tpath = work.inc\n",
            work.display()
        );
        std::fs::write(home.join(".gitconfig"), config).unwrap();

        let identity = identity(&home, &work);
        assert_eq!(identity.env()[0], ("GIT_AUTHOR_NAME", "Owner"));
        assert_eq!(identity.env()[2], ("GIT_AUTHOR_EMAIL", "me@work.example"));
    }

    /// A name that git strips to nothing makes git refuse the commit, so swarm's is used.
    #[test]
    fn only_a_name_git_can_commit_with_is_usable() {
        for value in [";", "<>", " ,, ", ""] {
            assert_eq!(usable(value), Err("has no letter or digit"), "{value:?}");
        }
        assert_eq!(usable("Owner Name"), Ok(()));
    }
}
