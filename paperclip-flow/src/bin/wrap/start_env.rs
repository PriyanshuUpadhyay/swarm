//! flow-wrap's own start environment: the names that it keeps across its restart, the names
//! that the agent gets, and the publish names, which go to the restarted copy through a pipe.

pub(super) use paperclip_flow::publish_env::{GH_TOKEN, GITHUB_TOKEN, PROXIES, SSH_AUTH_SOCK};
use paperclip_flow::{
    account_env,
    paperclip::adapter_env,
    publish_env::{PUBLISH_ONLY, PUBLISH_PREFIXES},
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs,
    io::{self, Read, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::{ffi::OsStrExt, process::CommandExt},
    },
    path::PathBuf,
    process::Command,
};

// The names that flow-wrap reads from its own environment. Code reads each one through these
// names, and the keep lists below hold them, so the restart cannot drop one that code reads.
pub(super) const HOME: &str = "HOME";
pub(super) const RUSTUP_HOME: &str = "RUSTUP_HOME";
pub(super) const MISE_DATA_DIR: &str = "MISE_DATA_DIR";
pub(super) const XDG_DATA_HOME: &str = "XDG_DATA_HOME";
pub(super) const CODEX_HOME: &str = "CODEX_HOME";
pub(super) const PI_CODING_AGENT_DIR: &str = "PI_CODING_AGENT_DIR";
pub(super) const GH_CONFIG_DIR: &str = "GH_CONFIG_DIR";
pub(super) const XDG_CONFIG_HOME: &str = "XDG_CONFIG_HOME";
pub(super) const TMPDIR: &str = "TMPDIR";

/// The only names that the child gets from flow-wrap's own environment, with every name that
/// starts with one of PASSED_PREFIXES. Paperclip's process may hold secrets, such as
/// `BETTER_AUTH_SECRET`, and none of them is here. The claude account selectors are not here
/// either, so claude reads no Keychain item.
const INHERITED: [&str; 17] = [
    "PATH",
    "USER",
    "LOGNAME",
    "SHELL",
    "LANG",
    "TERM",
    adapter_env::API_KEY,
    adapter_env::RUN_ID,
    adapter_env::AGENT_ID,
    adapter_env::COMPANY_ID,
    adapter_env::TASK_ID,
    adapter_env::WAKE_REASON,
    adapter_env::WAKE_COMMENT_ID,
    adapter_env::WAKE_PAYLOAD_JSON,
    adapter_env::APPROVAL_ID,
    adapter_env::APPROVAL_STATUS,
    adapter_env::LINKED_ISSUE_IDS,
];
const PASSED_PREFIXES: [&str; 3] = [
    "LC_",
    adapter_env::RUNTIME_TOOLS_PREFIX,
    adapter_env::WORKSPACE_PREFIX,
];
/// Names that flow-wrap itself reads and does not pass on: its own setup, the owner's tool and
/// CLI login folders, and what `swarm accounts pick` reads: swarm's data folder and the claude
/// account names (account_env::CLAUDE, the list that swarm's `Provider::Claude` reads too). No
/// other `SWARM_` name stays, because several of them name a program that swarm runs, such as
/// `SWARM_SECURITY_CMD`, and flow-wrap and the pick run outside the box.
const WRAPPER_ONLY: [&str; 13] = [
    "SWARM_HOME",
    HOME,
    GH_CONFIG_DIR,
    XDG_CONFIG_HOME,
    TMPDIR,
    adapter_env::API_URL,
    RUSTUP_HOME,
    MISE_DATA_DIR,
    XDG_DATA_HOME,
    CODEX_HOME,
    PI_CODING_AGENT_DIR,
    "PI_CODEX_HOME",
    "AGENT_ROUTING_CONFIG",
];
/// The names of flow-wrap's own environment that the push gets, besides the publish names.
pub(super) const PUSH_INHERITED: [&str; 5] = ["PATH", HOME, "USER", "LOGNAME", "LANG"];
/// The names of flow-wrap's own environment that the bundle step gets, besides the agent's
/// own HOME and TMPDIR: what git and /bin/sh need.
pub(super) const BUNDLE_INHERITED: [&str; 2] = ["PATH", "LANG"];
/// The names of flow-wrap's own environment that gh gets.
const TOKEN_READ_INHERITED: [&str; 6] = [
    "PATH",
    HOME,
    "USER",
    "LOGNAME",
    GH_CONFIG_DIR,
    XDG_CONFIG_HOME,
];
/// The publish names that gh also gets when it reaches GitHub for a push, so the access check and
/// the fork go the way that the push goes.
pub(super) const GH_NETWORK: [&str; 6] = [
    PROXIES[0], PROXIES[1], PROXIES[2], PROXIES[3], "NO_PROXY", "no_proxy",
];
/// Set on the restart, so flow-wrap restarts once: macOS adds names of its own at each start,
/// such as `__CF_USER_TEXT_ENCODING`. Its value is the descriptor of the pipe that holds the
/// publish names.
const OWN_ENV: &str = "FLOW_WRAP_OWN_ENV";
/// The publish names as `name NUL value NUL` pairs.
pub(super) type PublishEnv = Vec<(OsString, OsString)>;

/// The names of flow-wrap's own environment that gh gets, outside the box.
pub(super) fn gh_env() -> Vec<(&'static str, OsString)> {
    TOKEN_READ_INHERITED
        .iter()
        .filter_map(|name| Some((*name, env::var_os(name)?)))
        .collect()
}

/// An absolute path that the owner's environment names.
pub(super) fn setting(name: &str) -> Option<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
}

pub(super) fn passed(name: &str) -> bool {
    INHERITED.contains(&name)
        || PASSED_PREFIXES
            .iter()
            .any(|prefix| name.starts_with(prefix))
}

fn kept(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        passed(name) || WRAPPER_ONLY.contains(&name) || account_env::CLAUDE.contains(&name)
    })
}

fn publish_only(name: &OsStr) -> bool {
    name.to_str().is_some_and(|name| {
        PUBLISH_ONLY.contains(&name)
            || PROXIES.contains(&name)
            || PUBLISH_PREFIXES
                .iter()
                .any(|prefix| name.starts_with(prefix))
    })
}

/// Paperclip starts flow-wrap with its whole environment, and any process of the owner can read
/// a process's start environment back (KERN_PROCARGS2, which Seatbelt does not check). So
/// flow-wrap starts itself again, as the same process, with only the names that it or the agent
/// reads; Paperclip's own secrets then leave that copy. The publish names go to the copy through
/// a pipe, not its environment, so the agent cannot read them there. The restarted copy gets
/// them back; the first start returns only when the restart failed.
pub(super) fn restart_with_own_env() -> io::Result<PublishEnv> {
    if let Some(fd) = env::var_os(OWN_ENV) {
        return read_publish_env(&fd);
    }

    let program = env::current_exe()?;
    let pipe = publish_pipe(env::vars_os().filter(|(name, _)| publish_only(name)))?;
    Err(Command::new(program)
        .args(env::args_os().skip(1))
        .env_clear()
        .envs(env::vars_os().filter(|(name, _)| kept(name)))
        .env(OWN_ENV, pipe.as_raw_fd().to_string())
        .exec())
}

/// A pipe that holds `names` and has no writer left, so a read ends at the last name. The read
/// end stays open across exec. The write end does not block: names that do not fit in the
/// pipe's buffer fail the start instead of hanging it.
fn publish_pipe(names: impl Iterator<Item = (OsString, OsString)>) -> io::Result<OwnedFd> {
    let mut bytes = Vec::new();
    for (name, value) in names {
        for part in [name, value] {
            bytes.extend_from_slice(part.as_bytes());
            bytes.push(0);
        }
    }

    let (read, write) = io::pipe()?;
    let (read, write) = (OwnedFd::from(read), OwnedFd::from(write));
    // SAFETY: both descriptors are open; the flags keep the write end from blocking and let the
    // read end stay open across exec.
    unsafe {
        if libc::fcntl(write.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) != 0
            || libc::fcntl(read.as_raw_fd(), libc::F_SETFD, 0) != 0
        {
            return Err(io::Error::last_os_error());
        }
    }

    fs::File::from(write).write_all(&bytes)?;
    Ok(read)
}

fn read_publish_env(fd: &OsStr) -> io::Result<PublishEnv> {
    let fd: RawFd = fd
        .to_str()
        .and_then(|fd| fd.parse().ok())
        .ok_or_else(|| io::Error::other(format!("{OWN_ENV} is not a descriptor")))?;
    let mut bytes = Vec::new();
    // SAFETY: the first start made this descriptor for this process, and nothing else owns it.
    fs::File::from(unsafe { OwnedFd::from_raw_fd(fd) }).read_to_end(&mut bytes)?;

    let mut parts = bytes.split(|byte| *byte == 0).map(OsStr::from_bytes);
    let mut names = Vec::new();
    while let (Some(name), Some(value)) = (parts.next(), parts.next()) {
        names.push((name.to_owned(), value.to_owned()));
    }
    Ok(names)
}
