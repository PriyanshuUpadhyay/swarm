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

mod payload;
mod rights;

use crate::{group, runfile};
use payload::exec;
pub use payload::{report_exec_error, write_payload};
pub use rights::{Rights, grant};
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
/// How long one sweep may take: sudo's start and group::stop_boxed. A kill switch holds the run's
/// lock for a sweep and a group stop, so a run's lock waits longer than both (runfile.rs asserts
/// it for RUN_LOCK_WAIT).
pub(crate) const SWEEP_LIMIT: Duration = Duration::from_secs(15);
/// The agent may leave a large tree, such as `node_modules`.
const REMOVE_LIMIT: Duration = Duration::from_secs(600);
/// sudo, the agent side and chmod write nothing to stdout.
const MAX_OUTPUT: u64 = 1024;
/// The buffer for one user entry's strings.
const ENTRY_BUFFER: usize = 16 * 1024;
/// What a run's box marker records: the user its box runs as. A marker from before Phase 1c is
/// empty.
const MARKER_AGENT: &[u8] = b"box-user agent\n";
const MARKER_OWNER: &[u8] = b"box-user owner\n";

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

/// Stop every process of the run's box, as the agent user.
pub fn sweep(run: &Path) -> io::Result<()> {
    on_agent_side(RunOp::Sweep, run, SWEEP_LIMIT)
}

/// Empty the run's `home`, `tmp` and `work` as the agent user, so the owner's
/// `runfile::remove_home` can remove the rest: the owner cannot empty a folder that the agent
/// made.
fn remove(run: &Path) -> io::Result<()> {
    on_agent_side(RunOp::Remove, run, REMOVE_LIMIT)
}

/// The box marker's text for a new run folder: whether a box of the agent user may run in it.
/// With the feature, the agent side runs as the owner.
pub fn box_marker_text(agent: bool) -> &'static [u8] {
    if agent && !cfg!(feature = "same-user-agent") {
        MARKER_AGENT
    } else {
        MARKER_OWNER
    }
}

/// Remove a run folder: stop what is left of its box, let the agent side empty what the agent
/// user made, which the owner cannot, and then remove the rest as the owner. When sudo or the
/// agent side does not take the sweep, the owner stops the box only when it may stand in
/// (`owner_may_stand_in`); a failed agent pass is reported, and the owner pass then runs only
/// when the owner may stand in. Else, and when the sweep ran and failed, the folder and its box
/// marker stay, so that a later sweep can still find the box.
pub fn remove_run_folder(program: &str, run: &Path) -> io::Result<()> {
    match sweep(run) {
        Err(error) if not_taken(&error) && owner_may_stand_in(run)? => {
            eprintln!(
                "{program}: {error} for {}; the owner stops its box",
                run.display()
            );
            group::stop_boxed(run)?;
        }
        swept => swept?,
    }

    if let Err(error) = remove(run) {
        eprintln!(
            "{program}: the agent side could not empty the run folder {} ({error})",
            run.display()
        );
        if !owner_may_stand_in(run)? {
            return Err(error);
        }
    }
    runfile::remove_home(run)
}

/// Whether the owner may stop the box and remove a run folder alone after the agent side did not
/// take or finish a step: the folder has no box marker, or its marker records a box of the
/// owner. A marker with no record is from before Phase 1c only when the folder grants the agent
/// user nothing. Else the box may hold processes of the agent user, which the owner can neither
/// see nor stop, also one that wrote no file, and the box marker must stay so that a later sweep
/// finds them.
fn owner_may_stand_in(run: &Path) -> io::Result<bool> {
    let mut text = Vec::new();
    let marker = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(runfile::box_marker(run));
    match marker {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        marker => marker?
            .take(MARKER_AGENT.len() as u64)
            .read_to_end(&mut text)?,
    };

    match text.as_slice() {
        MARKER_OWNER => Ok(true),
        b"" => Ok(!rights::grants_search(run)?),
        _ => Ok(false),
    }
}

/// The error of an agent-side step that did not run: sudo refused it (no rule, no agent user, no
/// installed flow-wrap) or was stopped by a signal, or the agent side refused its user or the run
/// folder. A step that ran and failed is a plain error.
#[derive(Debug)]
struct NotTaken(String);

impl std::fmt::Display for NotTaken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for NotTaken {}

/// Whether an error of `sweep` or `remove` says that the agent side did not take the step.
pub fn not_taken(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<NotTaken>())
}

fn on_agent_side(op: RunOp, run: &Path, limit: Duration) -> io::Result<()> {
    // The agent side takes only a plain absolute path, and a state folder may be given relative.
    let run = fs::canonicalize(run)?;
    if cfg!(feature = "same-user-agent") {
        return run_op(op, &run);
    }

    let argv = command(&own_home()?, Op::Run(op), Some(&run));
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).env_clear().current_dir("/");
    let (status, _) = group::output_until(&mut command, Instant::now() + limit, MAX_OUTPUT)?;

    let name = Op::Run(op).name();
    let not_taken = |cause: String| Err(io::Error::other(NotTaken(cause)));
    match status.code() {
        Some(0) => Ok(()),
        Some(code) if code == i32::from(AGENT_OP_FAILED) => Err(io::Error::other(format!(
            "the agent side could not {name} the run folder"
        ))),
        Some(code) if code == i32::from(AGENT_REFUSED) => {
            not_taken(format!("the agent side refused the {name} (exit {code})"))
        }
        _ => not_taken(format!(
            "sudo did not run the agent side for the {name} ({status})"
        )),
    }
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
            eprintln!("flow-wrap: agent side: {name} failed ({})", error.kind());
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

/// A run folder for `sweep` and `remove`: an absolute path with no `.` or `..` part, in a `homes`
/// folder, that holds a box marker. The parts are read from the text, because `Path::components`
/// drops a `.` before any check could see it.
fn checked_run(run: &Path) -> Result<PathBuf, &'static str> {
    let text = run.as_os_str().as_bytes();
    let plain = text
        .split(|&byte| byte == b'/')
        .all(|part| part != b"." && part != b"..");
    if !run.is_absolute() || !plain {
        return Err("the run folder is not a plain absolute path");
    }

    if run.parent().and_then(Path::file_name) != Some(OsStr::new("homes")) {
        return Err("the run folder is not in a homes folder");
    }

    match runfile::box_marker(run).symlink_metadata() {
        Ok(marker) if marker.is_file() => Ok(run.to_owned()),
        _ => Err("the run folder has no box marker"),
    }
}

fn run_op(op: RunOp, run: &Path) -> io::Result<()> {
    match op {
        RunOp::Sweep => group::stop_boxed(run),
        RunOp::Remove => {
            let mut result = Ok(());
            for folder in runfile::agent_folders(run) {
                let emptied = runfile::empty_folder(&folder);
                if result.is_ok() {
                    result = emptied;
                }
            }
            result
        }
    }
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

    #[test]
    fn run_folder_check_reads_dot_parts_from_the_text() {
        let base = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("agent-user-test-{}", std::process::id()));
        let run = base.join("homes/run");
        fs::create_dir_all(&run).unwrap();
        File::create(runfile::box_marker(&run)).unwrap();

        let checked = checked_run(&run);
        let with_dot = checked_run(&run.join("."));
        let inner_dot = checked_run(&base.join("homes/./run"));
        fs::remove_dir_all(&base).unwrap();

        assert_eq!(checked, Ok(run));
        assert!(with_dot.is_err());
        assert!(inner_dot.is_err());
    }

    #[test]
    fn owner_stands_in_only_for_a_box_of_the_owner() {
        let run = std::env::temp_dir().join(format!("agent-user-stand-in-{}", std::process::id()));
        fs::create_dir_all(&run).unwrap();
        let mut answers = vec![owner_may_stand_in(&run).ok()];
        for text in [MARKER_AGENT, MARKER_OWNER, b""] {
            fs::write(runfile::box_marker(&run), text).unwrap();
            answers.push(owner_may_stand_in(&run).ok());
        }
        fs::remove_dir_all(&run).unwrap();

        // No marker; a box of the agent user that left no file; a box of the owner; a marker
        // from before Phase 1c in a folder that grants the agent user nothing.
        assert_eq!(answers, [Some(true), Some(false), Some(true), Some(true)]);
    }
}
