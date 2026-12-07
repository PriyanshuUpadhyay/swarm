//! The agent user (Phase 1c): each boxed step runs as the hidden user `_flowagent`, so the agent
//! cannot read the start environment, the 0600 files or the Keychain of the owner. flow-wrap
//! starts it through one sudoers rule, which `scripts/agent-user.sh` writes; this module owns
//! that rule's three commands, the agent side that runs them, and the folder rights.
//!
//! With the feature `same-user-agent`, which only `scripts/dev.sh` turns on, the same agent-side
//! code runs as the owner, with no sudo, no identity check and no ACL, because CI cannot make
//! users or run sudo.

use crate::{group, runfile};
use std::{
    ffi::{CStr, CString, OsStr, OsString},
    fs::File,
    io::{self, BufRead, BufReader, Read, Write},
    os::{
        fd::FromRawFd,
        unix::{
            ffi::{OsStrExt, OsStringExt},
            process::CommandExt,
        },
    },
    path::{Component, Path, PathBuf},
    process::{Command, ExitCode},
    time::{Duration, Instant},
};

pub const AGENT_USER: &str = "_flowagent";
/// flow-wrap's mode for the agent side: `--as-agent exec|sweep RUN|remove RUN`.
pub const AS_AGENT: &str = "--as-agent";
/// The only program that the agent side starts: every process of the agent user is in the box.
pub const SANDBOX_EXEC: &str = "/usr/bin/sandbox-exec";
/// The descriptor of a gated step's startup gate, and the byte that opens it.
pub const GATE_FD: i32 = 3;
pub const GATE_OPEN: u8 = b'1';
/// The agent side's exit when it refuses its user, its payload or its run folder.
pub const AGENT_REFUSED: u8 = 125;
const CANNOT_EXECUTE: u8 = 127;
const SUDO: &str = "/usr/bin/sudo";
const CHMOD: &str = "/bin/chmod";
/// The `admin` group, whose members may become root.
const ADMIN_GID: u32 = 80;
const SWEEP_LIMIT: Duration = Duration::from_secs(15);
/// The agent may leave a large tree, such as `node_modules`.
const REMOVE_LIMIT: Duration = Duration::from_secs(600);
const ACL_LIMIT: Duration = Duration::from_secs(10);
/// The most names, and the longest name or value, that a payload may hold.
const MAX_ITEMS: usize = 65_536;
const MAX_ITEM: usize = 1 << 20;
/// sudo, the agent side and chmod write nothing to stdout.
const MAX_OUTPUT: u64 = 1024;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Op {
    Exec,
    Sweep,
    Remove,
}

impl Op {
    pub fn name(self) -> &'static str {
        match self {
            Op::Exec => "exec",
            Op::Sweep => "sweep",
            Op::Remove => "remove",
        }
    }

    fn parse(name: &OsStr) -> Option<Self> {
        [Op::Exec, Op::Sweep, Op::Remove]
            .into_iter()
            .find(|op| name == op.name())
    }
}

/// The flow-wrap that the sudoers rule names: the one that `launchd.sh install` puts in place.
pub fn installed_wrap(owner_home: &Path) -> PathBuf {
    owner_home.join(".swarm/flow-bin/bin/flow-wrap")
}

/// argv for one agent-side step: `sudo -n -u _flowagent <flow-wrap> --as-agent OP [RUN]`.
pub fn command(owner_home: &Path, op: Op, run: Option<&Path>) -> Vec<OsString> {
    let start = [SUDO, "-n", "-u", AGENT_USER].map(OsString::from);
    start
        .into_iter()
        .chain([installed_wrap(owner_home).into_os_string()])
        .chain([AS_AGENT, op.name()].map(OsString::from))
        .chain(run.map(|run| run.as_os_str().to_owned()))
        .collect()
}

/// Decision 4: refuse unless the user is the agent user, not root, not the sudo caller, and not
/// in `admin`.
pub fn identity_ok(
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

/// The home folder of the user who runs this, from the user database, as the sudoers rule names
/// it.
fn own_home() -> io::Result<PathBuf> {
    // SAFETY: getuid has no arguments and changes nothing.
    let uid = unsafe { libc::getuid() };
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut buffer = vec![0 as libc::c_char; 16 * 1024];
    let mut found = std::ptr::null_mut();
    // SAFETY: the entry and buffer are writable and their sizes are given.
    let result = unsafe {
        libc::getpwuid_r(
            uid,
            entry.as_mut_ptr(),
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    if result != 0 || found.is_null() {
        return Err(io::Error::other("the owner's user entry is unavailable"));
    }
    // SAFETY: getpwuid_r filled the entry, whose strings point into the buffer.
    let dir = unsafe { CStr::from_ptr((*found).pw_dir) };
    Ok(PathBuf::from(OsStr::from_bytes(dir.to_bytes())))
}

/// The agent user's ID.
fn agent_uid() -> Option<u32> {
    let name = CString::new(AGENT_USER).ok()?;
    let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
    let mut buffer = vec![0 as libc::c_char; 16 * 1024];
    let mut found = std::ptr::null_mut();
    // SAFETY: the name is NUL-terminated; the entry and buffer are writable and sized.
    let result = unsafe {
        libc::getpwnam_r(
            name.as_ptr(),
            entry.as_mut_ptr(),
            buffer.as_mut_ptr(),
            buffer.len(),
            &mut found,
        )
    };
    // SAFETY: on success getpwnam_r filled the entry that `found` points to.
    (result == 0 && !found.is_null()).then(|| unsafe { (*found).pw_uid })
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
    on_agent_side(Op::Sweep, run, SWEEP_LIMIT)
}

/// Empty the run's `home`, `tmp` and `work` as the agent user, so the owner's
/// `runfile::remove_home` can remove the rest: the owner cannot empty a folder that the agent
/// made.
pub fn remove(run: &Path) -> io::Result<()> {
    on_agent_side(Op::Remove, run, REMOVE_LIMIT)
}

fn on_agent_side(op: Op, run: &Path, limit: Duration) -> io::Result<()> {
    if cfg!(feature = "same-user-agent") {
        return run_op(op, run);
    }

    let argv = command(&own_home()?, op, Some(run));
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).env_clear().current_dir("/");
    let (status, _) = group::output_until(&mut command, Instant::now() + limit, MAX_OUTPUT)?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other(format!(
            "the agent side could not {} the run folder ({status})",
            op.name()
        )))
    }
}

/// The rights that the agent user gets on a folder or file that the owner makes (Decision 6).
#[derive(Clone, Copy)]
pub enum Rights {
    /// Pass through a folder, such as the run folder.
    Search,
    /// Change everything in a folder, but not move or remove the folder itself, so the agent
    /// cannot rename its `home` (it has no `delete_child` on the run folder).
    Full,
    /// Read one file, such as the codex or pi login copy, and nothing it inherited.
    ReadOnly,
}

impl Rights {
    fn entries(self) -> &'static [&'static str] {
        match self {
            Rights::Search => &["search"],
            Rights::Full => &[
                "list,add_file,search,add_subdirectory,delete_child,readattr,writeattr,readextattr,writeextattr,readsecurity",
                "read,write,execute,delete,append,delete_child,readattr,writeattr,readextattr,writeextattr,readsecurity,file_inherit,directory_inherit,only_inherit",
            ],
            Rights::ReadOnly => &["read,readattr,readextattr,readsecurity"],
        }
    }
}

/// Give the agent user `rights` on `path` with ACL entries; the owner cannot give a file to
/// another user. A no-op when the feature runs the agent side as the owner.
pub fn grant(path: &Path, rights: Rights) -> io::Result<()> {
    if cfg!(feature = "same-user-agent") {
        return Ok(());
    }
    if matches!(rights, Rights::ReadOnly) {
        chmod(&[OsStr::new("-N"), path.as_os_str()])?;
    }
    for entry in rights.entries() {
        let entry = format!("user:{AGENT_USER} allow {entry}");
        chmod(&[OsStr::new("+a"), OsStr::new(&entry), path.as_os_str()])?;
    }
    Ok(())
}

fn chmod(args: &[&OsStr]) -> io::Result<()> {
    let mut command = Command::new(CHMOD);
    command.args(args).env_clear();
    let (status, _) = group::output_until(&mut command, Instant::now() + ACL_LIMIT, MAX_OUTPUT)?;
    if status.success() {
        Ok(())
    } else {
        Err(io::Error::other("the agent user's rights could not be set"))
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

    match args.as_slice() {
        [op] if Op::parse(op) == Some(Op::Exec) => exec(),
        [op, run] => {
            let Some(op @ (Op::Sweep | Op::Remove)) = Op::parse(op) else {
                return refuse("unknown op");
            };
            let run = match checked_run(Path::new(run)) {
                Ok(run) => run,
                Err(cause) => return refuse(cause),
            };
            match run_op(op, &run) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!(
                        "flow-wrap: agent side: {} failed ({})",
                        op.name(),
                        error.kind()
                    );
                    ExitCode::FAILURE
                }
            }
        }
        _ => refuse("unknown op"),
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

/// A run folder for `sweep` and `remove`: an absolute path with no `.` or `..`, in a `homes`
/// folder, that holds a box marker.
fn checked_run(run: &Path) -> Result<PathBuf, &'static str> {
    let plain = run
        .components()
        .all(|part| matches!(part, Component::RootDir | Component::Normal(_)));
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

fn run_op(op: Op, run: &Path) -> io::Result<()> {
    match op {
        Op::Sweep => group::stop_boxed(run),
        Op::Remove => {
            let mut result = Ok(());
            for folder in [
                runfile::agent_home(run),
                run.join("tmp"),
                runfile::home_copy(run),
            ] {
                let emptied = runfile::empty_folder(&folder);
                if result.is_ok() {
                    result = emptied;
                }
            }
            result
        }
        Op::Exec => Err(io::ErrorKind::InvalidInput.into()),
    }
}

/// A gated step's command, which flow-wrap writes on the gate: sudo resets the environment and
/// logs its command line, so the working folder, argv and environment, with any token, never go
/// there.
#[derive(Debug, PartialEq)]
pub struct Payload {
    pub cwd: OsString,
    pub argv: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

/// `cwd NUL argc NUL arg NUL... envc NUL (name NUL value NUL)...`
pub fn write_payload(
    out: &mut impl Write,
    cwd: &Path,
    argv: &[OsString],
    env: &[(OsString, OsString)],
) -> io::Result<()> {
    let mut bytes = Vec::new();
    let mut item = |value: &[u8]| {
        bytes.extend_from_slice(value);
        bytes.push(0);
    };
    item(cwd.as_os_str().as_bytes());
    item(argv.len().to_string().as_bytes());
    for arg in argv {
        item(arg.as_bytes());
    }
    item(env.len().to_string().as_bytes());
    for (name, value) in env {
        item(name.as_bytes());
        item(value.as_bytes());
    }
    out.write_all(&bytes)
}

fn read_item(input: &mut impl BufRead) -> io::Result<OsString> {
    let mut item = Vec::new();
    input.take(MAX_ITEM as u64 + 1).read_until(0, &mut item)?;
    if item.pop() != Some(0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "payload item is cut or too long",
        ));
    }
    Ok(OsString::from_vec(item))
}

fn read_count(input: &mut impl BufRead) -> io::Result<usize> {
    read_item(input)?
        .to_str()
        .and_then(|count| count.parse().ok())
        .filter(|&count| count <= MAX_ITEMS)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "payload count is invalid"))
}

fn read_payload(input: &mut impl BufRead) -> io::Result<Payload> {
    let cwd = read_item(input)?;
    let argc = read_count(input)?;
    let argv = (0..argc)
        .map(|_| read_item(input))
        .collect::<io::Result<_>>()?;
    let envc = read_count(input)?;
    let env = (0..envc)
        .map(|_| Ok((read_item(input)?, read_item(input)?)))
        .collect::<io::Result<_>>()?;
    Ok(Payload { cwd, argv, env })
}

/// Read the payload and then the open byte from the gate, and accept only a command under
/// sandbox-exec.
fn gated_command(gate: &mut impl BufRead) -> Result<Payload, &'static str> {
    let payload = read_payload(gate).map_err(|_| "the command on the gate is invalid")?;
    if payload.argv.first().map(OsString::as_os_str) != Some(OsStr::new(SANDBOX_EXEC)) {
        return Err("the command does not start with sandbox-exec");
    }

    let mut open = [0_u8];
    if gate.read_exact(&mut open).is_err() || open[0] != GATE_OPEN {
        return Err("the startup gate failed");
    }
    Ok(payload)
}

fn exec() -> ExitCode {
    // SAFETY: the gate is this process's descriptor 3, which flow-wrap or sudo passed open and
    // nothing else here owns; the reader closes it when it drops, before the exec.
    let gate = unsafe { File::from_raw_fd(GATE_FD) };
    let payload = gated_command(&mut BufReader::new(gate));
    let payload = match payload {
        Ok(payload) => payload,
        Err(cause) => {
            eprintln!("flow-wrap: agent side: {cause}");
            return ExitCode::from(AGENT_REFUSED);
        }
    };

    let error = Command::new(&payload.argv[0])
        .args(&payload.argv[1..])
        .env_clear()
        .envs(payload.env)
        .current_dir(payload.cwd)
        .exec();
    match error.kind() {
        io::ErrorKind::NotFound => eprintln!("flow-wrap: command or working folder not found"),
        io::ErrorKind::PermissionDenied => {
            eprintln!("flow-wrap: command is not executable or permission was denied");
        }
        kind => eprintln!("flow-wrap: could not execute command ({kind})"),
    }
    ExitCode::from(CANNOT_EXECUTE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identity_check_refuses_every_wrong_user() {
        let agent = 450;
        assert_eq!(identity_ok(agent, Some(501), agent, &[agent]), Ok(()));
        assert!(identity_ok(0, Some(501), 0, &[0]).is_err());
        assert!(identity_ok(501, Some(501), agent, &[20]).is_err());
        assert!(identity_ok(agent, Some(agent), agent, &[agent]).is_err());
        assert!(identity_ok(agent, Some(501), agent, &[agent, ADMIN_GID]).is_err());
    }

    #[test]
    fn agent_side_runs_only_a_command_under_sandbox_exec() {
        let gated = |program: &str| {
            let mut bytes = Vec::new();
            let argv = [program, "-p", "(version 1)", "--", "/bin/true"].map(OsString::from);
            let env = [("TOKEN".into(), "secret".into())];
            write_payload(&mut bytes, Path::new("/tmp"), &argv, &env).unwrap();
            bytes.push(GATE_OPEN);
            gated_command(&mut bytes.as_slice())
        };

        let accepted = gated(SANDBOX_EXEC).unwrap();
        assert_eq!(accepted.env, [("TOKEN".into(), "secret".into())]);
        assert!(gated("/bin/sh").is_err());
    }
}
