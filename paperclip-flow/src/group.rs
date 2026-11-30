use std::{
    io,
    os::unix::process::ExitStatusExt,
    process::ExitStatus,
    thread,
    time::{Duration, Instant},
};

const POLL: Duration = Duration::from_millis(20);
const TERM_GRACE: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Member {
    pub pid: i32,
    pub start_marker: u64,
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

pub fn members(pgid: i32) -> io::Result<Vec<Member>> {
    let mut members = Vec::new();
    for pid in candidate_pids(pgid)? {
        if let Some(info) = process(pid)?
            && info.pgid == pgid
        {
            members.push(Member {
                pid,
                start_marker: info.start_marker,
            });
        }
    }
    members.sort_unstable_by_key(|member| member.pid);
    Ok(members)
}

pub fn wait(pid: i32, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child_status(pid)? {
            return Ok(Some(status));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        thread::sleep(remaining.min(POLL));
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

/// Stops a group whose leader is an unreaped child of this process.
pub fn stop(pgid: i32, leader_start: u64) -> io::Result<()> {
    safe_group(pgid)?;
    child_status(pgid)?;
    if let Some(info) = process(pgid)?
        && (info.pgid != pgid || info.start_unix_secs != leader_start)
    {
        return Err(io::Error::other(
            "owned process group identity does not match",
        ));
    }
    // The caller owns the unreaped leader, so the kernel cannot recycle this PGID.
    if members(pgid).is_ok_and(|members| members.is_empty()) {
        return Ok(());
    }
    signal(pgid, libc::SIGTERM)?;
    if !wait_empty(pgid) {
        signal(pgid, libc::SIGKILL)?;
    }
    Ok(())
}

/// Stops a group only while a recorded live member proves its identity.
/// Returns false if the identity cannot be proved before a required signal.
pub fn stop_verified(pgid: i32, expected: &[Member]) -> io::Result<bool> {
    if safe_group(pgid).is_err() {
        return Ok(false);
    }
    if !verified_signal(pgid, expected, libc::SIGTERM)? {
        return Ok(false);
    }
    if wait_empty(pgid) {
        return Ok(true);
    }
    verified_signal(pgid, expected, libc::SIGKILL)
}

fn verified_signal(pgid: i32, expected: &[Member], sig: i32) -> io::Result<bool> {
    if let Some(leader) = process(pgid)?
        && !expected.contains(&Member {
            pid: pgid,
            start_marker: leader.start_marker,
        })
    {
        return Ok(false);
    }
    for member in expected {
        if let Some(info) = process(member.pid)?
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

fn wait_empty(pgid: i32) -> bool {
    let deadline = Instant::now() + TERM_GRACE;
    loop {
        if members(pgid).is_ok_and(|members| members.is_empty()) {
            return true;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return false;
        }
        thread::sleep(remaining.min(POLL));
    }
}

#[cfg(target_os = "macos")]
fn process(pid: i32) -> io::Result<Option<Process>> {
    if pid <= 1 {
        return Ok(None);
    }
    let mut info = std::mem::MaybeUninit::<libc::proc_bsdinfo>::uninit();
    let size = std::mem::size_of::<libc::proc_bsdinfo>() as i32;
    // SAFETY: the kernel receives a writable buffer of the declared flavor's exact size.
    let written = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDTBSDINFO,
            0,
            info.as_mut_ptr().cast(),
            size,
        )
    };
    if written != size {
        let error = io::Error::last_os_error();
        return if error.raw_os_error() == Some(libc::ESRCH) {
            Ok(None)
        } else {
            Err(error)
        };
    }
    // SAFETY: proc_pidinfo returned the full size of the selected structure.
    let info = unsafe { info.assume_init() };
    if info.pbi_status == libc::SZOMB {
        return Ok(None);
    }
    Ok(Some(Process {
        pgid: info.pbi_pgid as i32,
        start_unix_secs: info.pbi_start_tvsec,
        start_marker: info.pbi_start_tvsec * 1_000_000 + info.pbi_start_tvusec,
    }))
}

#[cfg(target_os = "macos")]
fn candidate_pids(pgid: i32) -> io::Result<Vec<i32>> {
    // macOS sys/proc_info.h: select processes in this group.
    const PROC_PGRP_ONLY: u32 = 2;
    let mut pids = vec![0_i32; 32];
    loop {
        let size = (pids.len() * std::mem::size_of::<i32>()) as i32;
        // SAFETY: the buffer has the declared capacity and stores native pid_t integers.
        let written = unsafe {
            libc::proc_listpids(PROC_PGRP_ONLY, pgid as u32, pids.as_mut_ptr().cast(), size)
        };
        if written < 0 {
            return Err(io::Error::last_os_error());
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
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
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
    if BOOT.get().is_none() {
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
        let _ = BOOT.set((boot, ticks as u64));
    }
    let (boot, ticks) = BOOT.get().copied().ok_or_else(invalid)?;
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
