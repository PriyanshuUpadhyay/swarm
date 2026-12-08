//! A new login copy in a run's agent home for the next attempt of an account switch (Phase 1b,
//! state/account-switch.md), written once no process of the agent's box runs.

use super::{Rights, grant};
use crate::{
    fd::{open_at, unlink},
    runfile,
};
use std::{
    ffi::CString,
    fs::{File, OpenOptions},
    io::{self, Write},
    os::{
        fd::{AsRawFd, OwnedFd},
        unix::fs::OpenOptionsExt,
    },
    path::Path,
};

/// The name of a codex or pi login file, and of the agent's copy of it.
pub const LOGIN_FILE: &str = "auth.json";

/// Replace the login copy `<agent home>/<dir>/auth.json` of the run folder `run` with a new file
/// that holds `content`, which the agent user may only read. The agent may change all of its
/// home, and could make `<dir>` a link to its work folder, whose files the push sends. So the
/// folders are opened, the old copy removed and the new one made without following a link. The
/// read-only right then goes on by path, which follows links; that is safe only because the
/// caller has stopped every process of the agent's box, so nothing can change the path between
/// the two. `dir` is one name, such as `.codex`.
pub fn replace_login_copy(run: &Path, dir: &str, content: &[u8]) -> io::Result<()> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidInput);
    if dir.contains('/') || matches!(dir, "" | "." | "..") {
        return Err(invalid());
    }
    let name = |text: &str| CString::new(text).map_err(|_| invalid());
    // runfile owns the name of the agent's home in a run folder.
    let home_path = runfile::agent_home(run);
    let home_name = home_path.file_name().and_then(|name| name.to_str());

    let folder: OwnedFd = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(run)?
        .into();
    let home_name = name(home_name.ok_or_else(invalid)?)?;
    let home = open_at(folder.as_raw_fd(), &home_name, libc::O_DIRECTORY, 0)?;
    let login = open_at(home.as_raw_fd(), &name(dir)?, libc::O_DIRECTORY, 0)?;
    let file = name(LOGIN_FILE)?;

    match unlink(login.as_raw_fd(), &file, 0) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => (),
    }
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL;
    let copy = open_at(login.as_raw_fd(), &file, flags, 0o600)?;
    File::from(copy).write_all(content)?;

    grant(&home_path.join(dir).join(LOGIN_FILE), Rights::ReadOnly)
}
