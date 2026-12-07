use crate::{invalid, time_left};
use std::{
    io::{self, Read},
    os::{
        fd::OwnedFd,
        unix::{net::UnixStream, process::ExitStatusExt},
    },
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::{Duration, Instant},
};

mod boxed;
pub use boxed::stop_boxed;

const POLL: Duration = Duration::from_millis(20);
const OUTPUT_POLL: Duration = Duration::from_millis(5);
pub(crate) const TERM_GRACE: Duration = Duration::from_secs(5);
pub(crate) const KILL_GRACE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Member {
    pub pid: i32,
    pub start_marker: u64,
}

pub struct GroupMembers {
    pub known: Vec<Member>,
    unreadable: Vec<i32>,
}

impl GroupMembers {
    pub fn is_empty(&self) -> bool {
        self.known.is_empty() && self.unreadable.is_empty()
    }
}

struct Process {
    pgid: i32,
    start_unix_secs: u64,
    start_marker: u64,
}

pub fn process_start(pid: i32) -> io::Result<Option<u64>> {
    Ok(process(pid)?.map(|info| info.start_unix_secs))
}

pub fn identity(pid: i32) -> io::Result<Option<Member>> {
    Ok(process(pid)?.map(|info| Member {
        pid,
        start_marker: info.start_marker,
    }))
}

pub fn leader_changed(pgid: i32, recorded_start: u64) -> bool {
    process_start(pgid).is_ok_and(|start| start.is_some_and(|start| start != recorded_start))
}

pub fn is_empty(pgid: i32) -> bool {
    members(pgid).is_ok_and(|members| members.is_empty())
}

pub fn members(pgid: i32) -> io::Result<GroupMembers> {
    let (mut known, mut unreadable) = (Vec::new(), Vec::new());
    for pid in candidate_pids(pgid)? {
        match process(pid) {
            Ok(Some(info)) if info.pgid == pgid => known.push(Member {
                pid,
                start_marker: info.start_marker,
            }),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied => unreadable.push(pid),
            Err(error) => return Err(error),
        }
    }

    known.sort_unstable_by_key(|member| member.pid);
    Ok(GroupMembers { known, unreadable })
}

pub fn wait(pid: i32, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child_status(pid)? {
            return Ok(Some(status));
        }

        let Ok(remaining) = time_left(deadline) else {
            return Ok(None);
        };
        thread::sleep(remaining.min(POLL));
    }
}

/// Wait for `child` until `deadline`; at the deadline it is killed and reaped, and the error is
/// `TimedOut`.
pub(crate) fn wait_child(child: &mut Child, deadline: Instant) -> io::Result<ExitStatus> {
    loop {
        let checked = child
            .try_wait()
            .and_then(|status| Ok((status, time_left(deadline)?)));
        match checked {
            Ok((Some(status), _)) => return Ok(status),
            Ok((None, remaining)) => thread::sleep(remaining.min(OUTPUT_POLL)),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
    }
}

/// Returns the exit status without reaping; the reserved PID cannot be recycled.
pub fn child_status(pid: i32) -> io::Result<Option<ExitStatus>> {
    loop {
        // SAFETY: `siginfo_t` is zero-initialized for WNOHANG and filled by waitid on exit.
        let mut status: libc::siginfo_t = unsafe { std::mem::zeroed() };
        // SAFETY: status points to a writable siginfo_t; WNOWAIT prevents the reap.
        let result = unsafe {
            libc::waitid(
                libc::P_PID,
                pid as _,
                &mut status,
                libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
            )
        };

        if result == 0 {
            // SAFETY: initialized by waitid when an exit was observed, and otherwise zero.
            if unsafe { status.si_pid() } == 0 {
                return Ok(None);
            }
            // SAFETY: waitid provided SIGCHLD child status.
            let detail = unsafe { status.si_status() };
            let raw = match status.si_code {
                libc::CLD_EXITED => detail << 8,
                libc::CLD_DUMPED => detail | 0x80,
                _ => detail,
            };
            return Ok(Some(ExitStatus::from_raw(raw)));
        }

        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

/// Run a command with no stdin and no stderr, and keep at most `max` bytes of its stdout.
/// It reads stdout while it waits, so output over `max` is `InvalidData` at once, and the
/// deadline also covers a pipe that a leftover process holds open. On any error the command is
/// killed; a process that it started itself and that left its stdout open keeps running.
pub fn output_until(
    command: &mut Command,
    deadline: Instant,
    max: u64,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    output_until_stopped(command, deadline, max, &|| false)
}

/// `output_until`, which also ends as soon as `stopped` returns true: the command is killed and
/// the error is `Interrupted`.
pub fn output_until_stopped(
    command: &mut Command,
    deadline: Instant,
    max: u64,
    stopped: &dyn Fn() -> bool,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    time_left(deadline)?;
    let (mut stdout, writer) = UnixStream::pair()?;
    stdout.set_nonblocking(true)?;
    let child = command
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(writer))
        .stderr(Stdio::null())
        .spawn();
    // The command keeps its copy of the write end until it is replaced; EOF needs both closed.
    command.stdout(Stdio::null());
    let mut child = child?;

    let result = collect(&mut child, &mut stdout, deadline, stopped, max);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn collect(
    child: &mut Child,
    stdout: &mut UnixStream,
    deadline: Instant,
    stopped: &dyn Fn() -> bool,
    max: u64,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    let (mut output, mut buffer, mut open) = (Vec::new(), [0; 8192], true);

    loop {
        if stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }

        if open {
            match stdout.read(&mut buffer) {
                Ok(0) => open = false,
                Ok(count) => {
                    output.extend_from_slice(&buffer[..count]);

                    if output.len() as u64 > max {
                        return Err(invalid("command output is too long"));
                    }
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }

        if !open && let Some(status) = child.try_wait()? {
            return Ok((status, output));
        }
        thread::sleep(time_left(deadline)?.min(OUTPUT_POLL));
    }
}

/// Send TERM to a child that has not been reaped, such as sudo, which relays it to its command,
/// and wait up to TERM_GRACE for it to end. The child is not reaped.
pub fn term_child(child: &Child) -> io::Result<()> {
    let pid = child.id() as i32;
    if child_status(pid)?.is_some() {
        return Ok(());
    }

    // SAFETY: kill sends a signal to an integer PID; the unreaped child keeps its PID.
    unsafe { libc::kill(pid, libc::SIGTERM) };
    wait(pid, Instant::now() + TERM_GRACE).map(drop)
}

/// Stops a group started with `process_group(0)` whose leader has not been reaped.
pub fn stop(leader: &Child) -> io::Result<()> {
    let pgid = leader.id() as i32;
    safe_group(pgid)?;
    // waitid confirms this is our unreaped child, so the kernel cannot recycle its PGID.
    child_status(pgid)?;

    if is_empty(pgid) {
        return Ok(());
    }
    signal(pgid, libc::SIGTERM)?;
    if wait_empty(pgid, TERM_GRACE).unwrap_or(false) {
        return Ok(());
    }

    signal(pgid, libc::SIGKILL)?;
    confirm_stopped(pgid).map_err(Into::into)
}

#[derive(Debug)]
pub enum StopError {
    Listing(io::Error),
    Signal(io::Error),
    NotStopped,
}

impl StopError {
    pub fn kind(&self) -> io::ErrorKind {
        match self {
            Self::Listing(error) | Self::Signal(error) => error.kind(),
            Self::NotStopped => io::ErrorKind::TimedOut,
        }
    }
}

impl From<StopError> for io::Error {
    fn from(error: StopError) -> Self {
        match error {
            StopError::Listing(error) | StopError::Signal(error) => error,
            StopError::NotStopped => {
                io::Error::new(error.kind(), "process group could not be confirmed stopped")
            }
        }
    }
}

/// Stops a group only while a recorded live member proves its identity.
/// Returns false if the identity cannot be proved before a required signal.
pub fn stop_verified(pgid: i32, expected: &[Member]) -> Result<bool, StopError> {
    if safe_group(pgid).is_err() {
        return Ok(false);
    }
    if !verified_signal(pgid, expected, libc::SIGTERM).map_err(StopError::Signal)? {
        return Ok(false);
    }
    if wait_empty(pgid, TERM_GRACE).unwrap_or(false) {
        return Ok(true);
    }

    if !verified_signal(pgid, expected, libc::SIGKILL).map_err(StopError::Signal)? {
        return Ok(false);
    }
    confirm_stopped(pgid)?;
    Ok(true)
}

fn verified_signal(pgid: i32, expected: &[Member], sig: i32) -> io::Result<bool> {
    if let Ok(Some(leader)) = process(pgid)
        && !expected.contains(&Member {
            pid: pgid,
            start_marker: leader.start_marker,
        })
    {
        return Ok(false);
    }

    for member in expected {
        if let Ok(Some(info)) = process(member.pid)
            && info.pgid == pgid
            && info.start_marker == member.start_marker
        {
            // Darwin and portable POSIX have no atomic identity-checked killpg. A group could
            // disappear and the PGID be recycled between this final lookup and the signal.
            signal(pgid, sig)?;
            return Ok(true);
        }
    }
    Ok(false)
}

fn safe_group(pgid: i32) -> io::Result<()> {
    // SAFETY: getpgrp has no arguments and does not mutate process state.
    if pgid <= 1 || pgid == unsafe { libc::getpgrp() } {
        return Err(io::Error::other("unsafe process group ID"));
    }
    Ok(())
}

fn signal(pgid: i32, sig: i32) -> io::Result<()> {
    // SAFETY: verify the group is neither a special group nor our own before signaling it.
    safe_group(pgid)?;
    if unsafe { libc::killpg(pgid, sig) } != 0 {
        let error = io::Error::last_os_error();
        if error.raw_os_error() != Some(libc::ESRCH) {
            return Err(error);
        }
    }
    Ok(())
}

fn confirm_stopped(pgid: i32) -> Result<(), StopError> {
    if wait_empty(pgid, KILL_GRACE).map_err(StopError::Listing)? {
        Ok(())
    } else {
        Err(StopError::NotStopped)
    }
}

fn wait_empty(pgid: i32, grace: Duration) -> io::Result<bool> {
    let deadline = Instant::now() + grace;
    loop {
        let listing = members(pgid);
        if listing.as_ref().is_ok_and(|members| members.is_empty()) {
            return Ok(true);
        }

        let Ok(remaining) = time_left(deadline) else {
            return listing.map(|_| false);
        };
        thread::sleep(remaining.min(POLL));
    }
}

#[cfg(target_os = "macos")]
fn process(pid: i32) -> io::Result<Option<Process>> {
    if pid <= 1 {
        return Ok(None);
    }

    let info = match pidinfo::<libc::proc_bsdinfo>(pid, libc::PROC_PIDTBSDINFO) {
        Ok(Some(info)) => info,
        Ok(None) => return Ok(None),
        // Another user's process, such as sudo or the agent user's (Phase 1c): only the short
        // record and the kernel's process list are open to every user.
        Err(error) if error.raw_os_error() == Some(libc::EPERM) => return foreign_process(pid),
        Err(error) => return Err(error),
    };

    if info.pbi_status == libc::SZOMB {
        return Ok(None);
    }
    Ok(Some(Process {
        pgid: info.pbi_pgid as i32,
        start_unix_secs: info.pbi_start_tvsec,
        start_marker: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
    }))
}

/// sys/proc_info.h `struct proc_bsdshortinfo`. The swarm crate's lock pins a libc that does not
/// declare it, so it is declared here.
#[cfg(target_os = "macos")]
#[repr(C)]
struct ShortRecord {
    pbsi_pid: u32,
    pbsi_ppid: u32,
    pbsi_pgid: u32,
    pbsi_status: u32,
    pbsi_comm: [libc::c_char; 16],
    pbsi_flags: u32,
    pbsi_uid: libc::uid_t,
    pbsi_gid: libc::gid_t,
    pbsi_ruid: libc::uid_t,
    pbsi_rgid: libc::gid_t,
    pbsi_svuid: libc::uid_t,
    pbsi_svgid: libc::gid_t,
    pbsi_rfu: u32,
}

/// sys/proc_info.h: the short record, which every user may read.
#[cfg(target_os = "macos")]
const PROC_PIDT_SHORTBSDINFO: libc::c_int = 13;

/// The short record of `pid`, which every user may read.
#[cfg(target_os = "macos")]
fn short_record(pid: i32) -> io::Result<Option<ShortRecord>> {
    pidinfo(pid, PROC_PIDT_SHORTBSDINFO)
}

/// The record of `pid` that `flavor` selects, whose type is `T`, or none for a process that is
/// gone.
#[cfg(target_os = "macos")]
fn pidinfo<T>(pid: i32, flavor: libc::c_int) -> io::Result<Option<T>> {
    let mut info = std::mem::MaybeUninit::<T>::uninit();
    let size = std::mem::size_of::<T>() as i32;
    // SAFETY: the kernel receives a writable buffer of the declared flavor's exact size.
    let written = unsafe { libc::proc_pidinfo(pid, flavor, 0, info.as_mut_ptr().cast(), size) };

    if written != size {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(None)
        } else {
            Err(error)
        };
    }

    // SAFETY: proc_pidinfo returned the full size of the selected structure, which is T's.
    Ok(Some(unsafe { info.assume_init() }))
}

/// The identity of another user's process: its group and state from the short record, and
/// its start time from the kernel's process list (`sysctl kern.proc.pid`), which `ps` reads for
/// every process too.
#[cfg(target_os = "macos")]
fn foreign_process(pid: i32) -> io::Result<Option<Process>> {
    let Some(short) = short_record(pid)? else {
        return Ok(None);
    };
    if short.pbsi_status == libc::SZOMB {
        return Ok(None);
    }
    let Some((secs, micros)) = sysctl_start(pid)? else {
        return Ok(None);
    };
    Ok(Some(Process {
        pgid: short.pbsi_pgid as i32,
        start_unix_secs: secs,
        start_marker: secs * 1_000_000 + micros,
    }))
}

/// The start time of `pid` from its `kinfo_proc`. libc does not declare the struct; its first
/// field, `kp_proc.p_un`, holds `p_starttime`, a `timeval`, so only that offset is read.
#[cfg(target_os = "macos")]
fn sysctl_start(pid: i32) -> io::Result<Option<(u64, u64)>> {
    // sys/sysctl.h: sizeof(struct kinfo_proc) is 648 on arm64 and x86_64.
    let mut buffer = [0_u64; 81];
    let mut size = std::mem::size_of_val(&buffer);
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid];

    // SAFETY: mib has its declared length, and the buffer has the size that `size` names.
    let result = unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            mib.len() as u32,
            buffer.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    };

    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    if size == 0 {
        return Ok(None);
    }
    if size < std::mem::size_of::<libc::timeval>() {
        return Err(io::Error::other("could not read process start"));
    }

    // timeval on Darwin: tv_sec (i64), then tv_usec (i32).
    let secs = buffer[0];
    let micros = u64::from(buffer[1] as u32);
    Ok(Some((secs, micros)))
}

#[cfg(target_os = "macos")]
fn candidate_pids(pgid: i32) -> io::Result<Vec<i32>> {
    // macOS sys/proc_info.h: select processes in this group.
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = vec![0_i32; 32];
    loop {
        let size = (pids.len() * std::mem::size_of::<i32>()) as i32;
        // SAFETY: __error points to thread-local errno. The PID buffer has the declared size.
        let written = unsafe {
            *libc::__error() = 0;
            libc::proc_listpids(PROC_PGRP_ONLY, pgid as u32, pids.as_mut_ptr().cast(), size)
        };

        let error = io::Error::last_os_error();
        if written < 0 || written == 0 && error.raw_os_error() != Some(0) {
            return Err(error);
        }

        if written < size {
            pids.truncate(written as usize / std::mem::size_of::<i32>());
            return Ok(pids);
        }
        if pids.len() >= 65536 {
            return Err(io::Error::other("process group too large"));
        }
        pids.resize(pids.len() * 2, 0);
    }
}

#[cfg(target_os = "linux")]
fn process(pid: i32) -> io::Result<Option<Process>> {
    if pid <= 1 {
        return Ok(None);
    }
    use std::sync::OnceLock;
    static BOOT: OnceLock<(u64, u64)> = OnceLock::new();

    let stat = match std::fs::read(format!("/proc/{pid}/stat")) {
        Ok(stat) => stat,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                || error.raw_os_error() == Some(libc::ESRCH) =>
        {
            return Ok(None);
        }
        Err(error) => return Err(error),
    };

    let invalid = || io::Error::other("could not read process identity");
    let end = stat
        .iter()
        .rposition(|byte| *byte == b')')
        .ok_or_else(invalid)?;
    let stat = std::str::from_utf8(&stat[end + 1..]).map_err(|_| invalid())?;
    let mut fields = stat.split_ascii_whitespace();
    if matches!(fields.next(), Some("Z" | "X")) {
        return Ok(None);
    }

    let pgid = fields
        .nth(1)
        .and_then(|value| value.parse().ok())
        .ok_or_else(invalid)?;
    let start_marker: u64 = fields
        .nth(16)
        .and_then(|value| value.parse().ok())
        .ok_or_else(invalid)?;

    let (boot, ticks) = match BOOT.get() {
        Some(&pair) => pair,
        None => {
            let boot = std::fs::read_to_string("/proc/stat")?
                .lines()
                .find_map(|line| line.strip_prefix("btime "))
                .and_then(|value| value.parse().ok())
                .ok_or_else(invalid)?;
            // SAFETY: _SC_CLK_TCK is a valid sysconf selector, with no pointers involved.
            let ticks = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
            if ticks <= 0 {
                return Err(invalid());
            }

            let pair = (boot, ticks as u64);
            let _ = BOOT.set(pair);
            pair
        }
    };

    let start_unix_secs = boot + start_marker / ticks;
    let start_marker = start_unix_secs * 1_000_000 + start_marker % ticks * 1_000_000 / ticks;
    Ok(Some(Process {
        pgid,
        start_unix_secs,
        start_marker,
    }))
}

#[cfg(target_os = "linux")]
fn candidate_pids(pgid: i32) -> io::Result<Vec<i32>> {
    let mut pids = Vec::new();
    for entry in std::fs::read_dir("/proc")? {
        if let Some(pid) = entry?
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<i32>().ok())
        {
            // SAFETY: getpgid reads the group of an integer PID without dereferencing pointers.
            if unsafe { libc::getpgid(pid) } == pgid {
                pids.push(pid);
            }
        }
    }

    Ok(pids)
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn another_users_record_gives_the_same_identity_as_the_full_record() {
        // SAFETY: getpid has no arguments and changes nothing.
        let pid = unsafe { libc::getpid() };
        let full = process(pid).unwrap().unwrap();
        let short = foreign_process(pid).unwrap().unwrap();
        assert_eq!(
            (short.pgid, short.start_marker),
            (full.pgid, full.start_marker)
        );
    }
}
