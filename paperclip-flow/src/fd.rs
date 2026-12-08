//! Steps on an open folder that never follow a link, for the run folders and the login copy.

use std::{
    ffi::CStr,
    io,
    os::fd::{FromRawFd, OwnedFd, RawFd},
};

/// `name` in the open folder `dir`, opened with `flags` and, for a new file, `mode`, never
/// through a link.
pub(crate) fn open_at(
    dir: RawFd,
    name: &CStr,
    flags: libc::c_int,
    mode: libc::c_uint,
) -> io::Result<OwnedFd> {
    let flags = flags | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    // SAFETY: name is a NUL-terminated string, and the mode is a plain number.
    let fd = unsafe { libc::openat(dir, name.as_ptr(), flags, mode) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openat returned a new descriptor that nothing else owns.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Remove `name` from the open folder `dir`; unlinkat never follows its last part.
pub(crate) fn unlink(dir: RawFd, name: &CStr, flags: libc::c_int) -> io::Result<()> {
    // SAFETY: name is a NUL-terminated string.
    check(unsafe { libc::unlinkat(dir, name.as_ptr(), flags) })
}

/// Ok for a libc call that returned 0, else its error.
pub(crate) fn check(result: libc::c_int) -> io::Result<()> {
    if result == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
