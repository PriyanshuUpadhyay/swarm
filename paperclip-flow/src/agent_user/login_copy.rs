//! A new login copy in a run's agent home for the next attempt of an account switch (Phase 1b,
//! Decision 10), written once no process of the agent's box runs.

use super::{Rights, grant};
use crate::runfile;
use std::{
    ffi::CString,
    fs::{File, OpenOptions},
    io::{self, Write},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd, RawFd},
        unix::fs::OpenOptionsExt,
    },
    path::Path,
};

/// Replace the login copy `<agent home>/<dir>/auth.json` of the run folder `run` with a new file
/// that holds `content`, which the agent user may only read. No step follows a link: the agent
/// may change all of its home, and could make `<dir>` a link to its work folder, whose files the
/// push sends. `dir` is one name, such as `.codex`.
pub fn replace_login_copy(run: &Path, dir: &str, content: &[u8]) -> io::Result<()> {
    let name = |text: &str| {
        CString::new(text)
            .ok()
            .filter(|_| !text.contains('/'))
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))
    };
    let folder: OwnedFd = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(run)?
        .into();
    let home = open_at(folder.as_raw_fd(), &name("home")?, libc::O_DIRECTORY, 0)?;
    let login = open_at(home.as_raw_fd(), &name(dir)?, libc::O_DIRECTORY, 0)?;
    let file = name("auth.json")?;

    // SAFETY: file is a NUL-terminated string; unlinkat never follows its last part.
    if unsafe { libc::unlinkat(login.as_raw_fd(), file.as_ptr(), 0) } != 0 {
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::NotFound {
            return Err(error);
        }
    }
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
    let copy = open_at(login.as_raw_fd(), &file, flags, 0o600)?;
    File::from(copy).write_all(content)?;
    grant(
        &runfile::agent_home(run).join(dir).join("auth.json"),
        Rights::ReadOnly,
    )
}

/// `name` in the open folder `dir`, opened with `flags`, never through a link.
fn open_at(
    dir: RawFd,
    name: &CString,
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
