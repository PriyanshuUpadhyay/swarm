use crate::time_left;
use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub(crate) const STATE_LOCK_WAIT: Duration = Duration::from_secs(10);

pub fn exclusive(path: &Path, deadline: Instant) -> io::Result<File> {
    exclusive_reporting_wait(path, deadline, || {})
}

/// The lock now, or `None` while another holder has it.
pub(crate) fn try_exclusive(path: &Path) -> io::Result<Option<File>> {
    let file = open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(error)) => Err(error),
    }
}

pub(crate) fn exclusive_reporting_wait(
    path: &Path,
    deadline: Instant,
    on_wait: impl FnOnce(),
) -> io::Result<File> {
    let mut on_wait = Some(on_wait);
    let file = open(path)?;

    loop {
        let remaining = time_left(deadline)?;
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => {
                if let Some(report) = on_wait.take() {
                    report();
                }
                thread::sleep(remaining.min(Duration::from_millis(20)))
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

fn open(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)
}
