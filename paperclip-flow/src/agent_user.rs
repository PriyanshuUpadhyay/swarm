//! The agent user (Phase 1c): each boxed step runs as the hidden user `_flowagent`, so the agent
//! cannot read the start environment, the 0600 files or the Keychain of the owner. flow-wrap
//! starts it through one sudoers rule, which `scripts/agent-user.sh` writes; this module owns
//! that rule's three commands, the agent side that runs them, and the folder rights.
//! `flow-wrap --print-agent-user-facts` prints the facts that the script also states, and
//! `agent-user.sh check` compares the two.
//!
//! With the feature `same-user-agent`, which only `scripts/dev.sh` and CI turn on, the same
//! agent-side code runs as the owner, with no sudo, no identity check and no ACL, because CI
//! cannot make users or run sudo.

mod login_copy;
mod payload;
mod rights;
mod run_folder;

use crate::{group, runfile};
pub use login_copy::{LOGIN_FILE, replace_login_copy};
use payload::exec;
pub use payload::{report_exec_error, write_payload};
pub use rights::{Rights, grant};
pub(crate) use run_folder::SWEEP_LIMIT;
pub use run_folder::{box_marker_text, not_taken, remove_run_folder, sweep};
use run_folder::{checked_run, run_op};
use std::{
    ffi::{CStr, CString, OsStr, OsString},
    fs::{self, File},
    io::{self, BufRead, BufReader, Read, Write},
    os::{
        fd::FromRawFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            fs::OpenOptionsExt,
            process::CommandExt,
        },
    },
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::{Duration, Instant},
};

pub const AGENT_USER: &str = "_flowagent";
/// The cause of a start or a read-back when the user, the rule or the gate is missing; the setup
/// panel's `agent_user` row reads it as "not set up".
pub const MISSING: &str = "agent user is not set up; run agent-user.sh install";
/// flow-wrap's mode for the agent side: `--as-agent exec|sweep RUN|remove RUN`.
pub const AS_AGENT: &str = "--as-agent";
/// The only program that the agent side starts: every process of the agent user is in the box.
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
/// The descriptor of a gated step's startup gate, and the byte that opens it.
pub const GATE_FD: i32 = 3;
pub const GATE_OPEN: u8 = b'1';
/// The agent side's exit when it refuses its user, its payload or its run folder.
pub const AGENT_REFUSED: u8 = 125;
/// The agent side's exit when its sweep or removal fails, so its caller can tell it from a
/// refusal and from sudo's own exit 1.
const AGENT_OP_FAILED: u8 = 124;
/// The exit of a gated step whose command could not start.
pub const CANNOT_EXECUTE: u8 = 127;
/// The flow-wrap that the sudoers rule names, in the owner home: the one that `launchd.sh
/// install` puts in place.
const INSTALLED_WRAP: &str = ".swarm/flow-bin/bin/flow-wrap";
const SUDO: &str = "/usr/bin/sudo";
/// The `admin` group, whose members may become root.
const ADMIN_GID: u32 = 80;
/// sudo, the agent side and chmod write nothing to stdout; sudo -n and the agent side write one
/// line to stderr when they fail.
const MAX_OUTPUT: u64 = 1024;
/// The buffer for one user entry's strings.
const ENTRY_BUFFER: usize = 16 * 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
enum Op {
    /// Read a command on the gate and run it.
    Exec,
    Run(RunOp),
}

/// An op on one run folder.
#[derive(Clone, Copy, Debug, PartialEq)]
enum RunOp {
    Sweep,
    Remove,
}

/// One table of the ops and their names, from which this builds both `OPS` and the match in
/// `Op::name`; a new variant that the table leaves out fails to build in that match.
macro_rules! ops {
    ($(($($op:tt)+) => $name:literal),+ $(,)?) => {
        /// Every op, which parse and the facts read.
        const OPS: &[Op] = &[$($($op)+),+];

        impl Op {
            /// The op's name in the sudoers rule, which `agent-user.sh` writes from the same names.
            fn name(self) -> &'static str {
                match self {
                    $($($op)+ => $name),+
                }
            }
        }
    };
}

ops! {
    (Op::Exec) => "exec",
    (Op::Run(RunOp::Sweep)) => "sweep",
    (Op::Run(RunOp::Remove)) => "remove",
}

impl Op {
    fn parse(name: &OsStr) -> Option<Self> {
        OPS.iter().copied().find(|op| name == op.name())
    }
}

/// The facts that `agent-user.sh` states too, one per line, for its check.
pub fn facts() -> String {
    let ops: Vec<_> = OPS.iter().copied().map(Op::name).collect();
    format!(
        "user {AGENT_USER}\nflag {AS_AGENT}\nops {}\ngate-fd {GATE_FD}\nadmin-gid {ADMIN_GID}\nwrap {INSTALLED_WRAP}",
        ops.join(" ")
    )
}

/// argv for one agent-side step: `sudo -n -u _flowagent <flow-wrap> --as-agent OP [RUN]`.
fn command(owner_home: &Path, op: Op, run: Option<&Path>) -> Vec<OsString> {
    let start = [SUDO, "-n", "-u", AGENT_USER].map(OsString::from);
    start
        .into_iter()
        .chain([owner_home.join(INSTALLED_WRAP).into_os_string()])
        .chain([AS_AGENT, op.name()].map(OsString::from))
        .chain(run.map(|run| run.as_os_str().to_owned()))
        .collect()
}

/// Decision 4: refuse unless the user is the agent user, not root, not the sudo caller, and not
/// in `admin`.
fn identity_ok(
    uid: u32,
    sudo_uid: Option<u32>,
    agent_uid: u32,
    groups: &[u32],
) -> Result<(), &'static str> {
    if uid == 0 {
        return Err("the agent side runs as root");
    }

    if uid != agent_uid {
        return Err("the agent side does not run as the agent user");
    }

    if sudo_uid == Some(uid) {
        return Err("the agent side runs as its caller");
    }

    if groups.contains(&ADMIN_GID) {
        return Err("the agent user is in the admin group");
    }
    Ok(())
}

/// One user entry from the user database: `lookup` is getpwuid_r or getpwnam_r with its key, and
/// `read` takes what it needs from the filled entry.
fn user_entry<T>(
    lookup: impl FnOnce(*mut libc::passwd, *mut libc::c_char, usize, *mut *mut libc::passwd) -> i32,
    read: impl FnOnce(&libc::passwd) -> T,
) -> Option<T> {
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut buffer = vec![0 as libc::c_char; ENTRY_BUFFER];
    let mut found = std::ptr::null_mut();

    let result = lookup(
        entry.as_mut_ptr(),
        buffer.as_mut_ptr(),
        buffer.len(),
        &mut found,
    );

    // SAFETY: on success the lookup filled the entry that `found` points to, whose strings point
    // into the buffer, which lives until `read` returns.
    (result == 0 && !found.is_null()).then(|| read(unsafe { &*found }))
}

/// The home folder of the user who runs this, from the user database, as the sudoers rule names
/// it.
fn own_home() -> io::Result<PathBuf> {
    // SAFETY: getuid has no arguments and changes nothing.
    let uid = unsafe { libc::getuid() };
    let lookup = |entry, buffer, size, found| {
        // SAFETY: the entry and buffer are writable and their sizes are given.
        unsafe { libc::getpwuid_r(uid, entry, buffer, size, found) }
    };
    let read = |entry: &libc::passwd| {
        // SAFETY: the entry's home is a NUL-terminated string in the lookup's buffer.
        let dir = unsafe { CStr::from_ptr(entry.pw_dir) };
        PathBuf::from(OsStr::from_bytes(dir.to_bytes()))
    };
    user_entry(lookup, read)
        .ok_or_else(|| io::Error::other("the owner's user entry is unavailable"))
}

/// The agent user's ID.
fn agent_uid() -> Option<u32> {
    let name = CString::new(AGENT_USER).ok()?;
    let lookup = |entry, buffer, size, found| {
        // SAFETY: the name is NUL-terminated; the entry and buffer are writable and sized.
        unsafe { libc::getpwnam_r(name.as_ptr(), entry, buffer, size, found) }
    };
    user_entry(lookup, |entry| entry.pw_uid)
}

/// The start of a gated agent step, which then reads its command on the gate: sudo with the
/// rule's `exec` command, or this flow-wrap's agent side when the feature runs it as the owner.
pub fn start_argv() -> io::Result<Vec<OsString>> {
    if cfg!(feature = "same-user-agent") {
        let program = std::env::current_exe()?;
        return Ok(vec![
            program.into_os_string(),
            AS_AGENT.into(),
            Op::Exec.name().into(),
        ]);
    }
    Ok(command(&own_home()?, Op::Exec, None))
}

/// flow-wrap's `--as-agent OP [RUN]`: check the user, then run one op.
pub fn agent_side(args: Vec<OsString>) -> ExitCode {
    let refuse = |cause: &str| {
        eprintln!("flow-wrap: agent side: {cause}");
        ExitCode::from(AGENT_REFUSED)
    };
    if let Err(cause) = check_identity() {
        return refuse(cause);
    }

    let (op, run) = match args.as_slice() {
        [op] if Op::parse(op) == Some(Op::Exec) => return exec(),
        [op, run] => match Op::parse(op) {
            Some(Op::Run(op)) => (op, run),
            _ => return refuse("unknown op"),
        },
        _ => return refuse("unknown op"),
    };

    let run = match checked_run(Path::new(run)) {
        Ok(run) => run,
        Err(cause) => return refuse(cause),
    };

    match run_op(op, &run) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let name = Op::Run(op).name();
            // The OS error tells EACCES from EPERM, which the kind does not.
            eprintln!("flow-wrap: agent side: {name} failed ({error})");
            ExitCode::from(AGENT_OP_FAILED)
        }
    }
}

fn check_identity() -> Result<(), &'static str> {
    if cfg!(feature = "same-user-agent") {
        return Ok(());
    }
    // SAFETY: getuid and geteuid have no arguments and change nothing.
    let (uid, euid) = unsafe { (libc::getuid(), libc::geteuid()) };
    if uid != euid {
        return Err("the agent side runs with another effective user");
    }
    let agent = agent_uid().ok_or("the agent user does not exist")?;
    let sudo_uid = std::env::var("SUDO_UID")
        .ok()
        .and_then(|uid| uid.parse().ok());
    identity_ok(uid, sudo_uid, agent, &groups()?)
}

fn groups() -> Result<Vec<u32>, &'static str> {
    // SAFETY: a count of 0 asks only for the number of groups.
    let count = unsafe { libc::getgroups(0, std::ptr::null_mut()) };
    let mut groups = vec![0 as libc::gid_t; count.max(0) as usize];
    // SAFETY: the buffer holds `count` group IDs.
    let count = unsafe { libc::getgroups(groups.len() as i32, groups.as_mut_ptr()) };
    if count < 0 {
        return Err("the agent side could not read its groups");
    }
    groups.truncate(count as usize);
    // SAFETY: getegid has no arguments and changes nothing.
    groups.push(unsafe { libc::getegid() });
    Ok(groups)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_check_refuses_every_wrong_user() {
        let agent = 450;
        assert_eq!(identity_ok(agent, Some(501), agent, &[agent]), Ok(()));
        assert!(identity_ok(0, Some(501), 0, &[0]).is_err());
        // Neither the agent user nor the caller: only the agent-user check refuses it.
        assert!(identity_ok(502, Some(501), agent, &[20]).is_err());
        assert!(identity_ok(agent, Some(agent), agent, &[agent]).is_err());
        assert!(identity_ok(agent, Some(501), agent, &[agent, ADMIN_GID]).is_err());
    }
}
