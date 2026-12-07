//! The processes of one run's agent box, found by their sandbox and not by their group.

use super::*;

/// How long the stop of a run's box may take.
#[cfg(target_os = "macos")]
const BOX_STOP: Duration = Duration::from_secs(5);
/// `proc_listallpids` gets a buffer of this many PIDs first, and doubles it up to MAX_PIDS.
#[cfg(target_os = "macos")]
const FIRST_PIDS: usize = 1024;
#[cfg(target_os = "macos")]
const MAX_PIDS: usize = 1 << 20;

#[cfg(target_os = "macos")]
unsafe extern "C" {
    /// libsystem_sandbox: whether the sandbox of `pid` allows `operation` (0) or denies it (1),
    /// or -1 when it cannot tell; with no operation, whether `pid` runs in a sandbox at all (1).
    /// libSystem exports it, but the SDK headers do not declare it; Chromium and WebKit call it
    /// the same way.
    fn sandbox_check(
        pid: libc::pid_t,
        operation: *const libc::c_char,
        filter: libc::c_int,
        ...
    ) -> libc::c_int;
}

/// What three sandbox checks say about one process: whether it runs in a sandbox, whether that
/// sandbox may read the run's box marker, and whether it may read the run folder itself. Only the
/// run's agent profile names the marker, and it does not let the agent read the run folder, so a
/// sandbox that reads everything is not the box.
#[cfg(target_os = "macos")]
#[derive(Debug, PartialEq)]
enum Seen {
    Out,
    In,
    /// A check could not answer (-1). It is not killed, because it may be any process of the
    /// owner, but the sweep does not report the box empty while one is left.
    Unknown,
}

#[cfg(target_os = "macos")]
fn seen(sandboxed: libc::c_int, marker: libc::c_int, run: libc::c_int) -> Seen {
    match (sandboxed, marker, run) {
        (0, _, _) | (_, 1, _) | (_, 0, 0) => Seen::Out,
        (1, 0, 1) => Seen::In,
        _ => Seen::Unknown,
    }
}

/// Stop every process of one run's agent box: each process of this user in a sandbox that may
/// read the run's box marker (runfile::box_marker) but not the run folder. A process that the
/// agent starts can leave its process group (setsid) and change every folder that the agent may
/// write, but not its sandbox, so this finds what a group stop misses, also after its parent
/// exited. A process whose details cannot be read counts as one of this user. Kill each one, and
/// list again until none is left, nor one that the checks could not place; after BOX_STOP it
/// fails. The run folder must exist, because the check resolves its real path.
#[cfg(target_os = "macos")]
pub fn stop_boxed(run: &Path) -> io::Result<()> {
    use std::{ffi::CString, os::unix::ffi::OsStrExt};
    // sandbox.h (private): a path filter, and no report of the denial in the system log.
    const FILTER_PATH: libc::c_int = 1;
    const NO_REPORT: libc::c_int = 0x4000_0000;
    let deadline = Instant::now() + BOX_STOP;
    let run = std::fs::canonicalize(run)?;
    let [marker, run] = [crate::runfile::box_marker(&run), run]
        .map(|path| CString::new(path.into_os_string().as_bytes()));
    let (marker, run) = (marker?, run?);
    let read = c"file-read-data";

    // SAFETY: geteuid and getpid have no arguments and change nothing.
    let (uid, own) = unsafe { (libc::geteuid(), libc::getpid()) };
    let boxed = |pid: i32| {
        // SAFETY: the operation and both paths are NUL-terminated strings that outlive the
        // calls; a path filter takes one path argument.
        let [sandboxed, marker, run] = unsafe {
            [
                sandbox_check(pid, std::ptr::null(), 0),
                sandbox_check(pid, read.as_ptr(), FILTER_PATH | NO_REPORT, marker.as_ptr()),
                sandbox_check(pid, read.as_ptr(), FILTER_PATH | NO_REPORT, run.as_ptr()),
            ]
        };
        seen(sandboxed, marker, run)
    };

    loop {
        let found: Vec<(i32, Seen)> = all_pids()?
            .into_iter()
            .filter(|&pid| pid != own)
            .filter(|&pid| match process(pid) {
                Ok(info) => info.is_some_and(|info| info.uid == uid),
                Err(_) => true,
            })
            .map(|pid| (pid, boxed(pid)))
            .filter(|(_, seen)| *seen != Seen::Out)
            .collect();
        if found.is_empty() {
            return Ok(());
        }

        for (pid, seen) in found {
            if seen == Seen::In {
                // SAFETY: kill sends a signal to an integer PID; ESRCH means it is gone already.
                unsafe { libc::kill(pid, libc::SIGKILL) };
            }
        }
        if Instant::now() >= deadline {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "processes of the run's box could not be stopped or checked",
            ));
        }
        thread::sleep(POLL);
    }
}

#[cfg(not(target_os = "macos"))]
pub fn stop_boxed(_run: &Path) -> io::Result<()> {
    Err(io::ErrorKind::Unsupported.into())
}

#[cfg(target_os = "macos")]
fn all_pids() -> io::Result<Vec<i32>> {
    let mut pids = vec![0_i32; FIRST_PIDS];
    loop {
        let size = (pids.len() * std::mem::size_of::<i32>()) as i32;
        // SAFETY: the PID buffer has the declared size.
        let count = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), size) };
        if count < 0 {
            return Err(io::Error::last_os_error());
        }

        if (count as usize) < pids.len() {
            pids.truncate(count as usize);
            return Ok(pids);
        }
        if pids.len() >= MAX_PIDS {
            return Err(io::Error::other("too many processes"));
        }
        pids.resize(pids.len() * 2, 0);
    }
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;

    #[test]
    fn a_check_that_fails_keeps_the_sweep_from_success() {
        // The box: sandboxed, may read the marker, may not read the run folder.
        assert_eq!(seen(1, 0, 1), Seen::In);
        // Not sandboxed, a sandbox that may not read the marker, or one that reads everything.
        for checks in [(0, 0, 0), (1, 1, 1), (1, 0, 0), (0, -1, -1), (1, 1, -1)] {
            assert_eq!(seen(checks.0, checks.1, checks.2), Seen::Out, "{checks:?}");
        }
        // A check that could not answer.
        for checks in [(-1, 0, 1), (1, -1, 1), (1, 0, -1)] {
            assert_eq!(
                seen(checks.0, checks.1, checks.2),
                Seen::Unknown,
                "{checks:?}"
            );
        }
    }
}
