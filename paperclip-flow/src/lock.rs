use crate::time_left;
use std::{
    fs::{File, OpenOptions, TryLockError},
    io,
    os::unix::fs::OpenOptionsExt,
    path::Path,
    thread,
    time::{Duration, Instant},
};

pub fn exclusive(path: &Path, deadline: Instant) -> io::Result<File> {
    let file = OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)?;

    loop {
        let remaining = time_left(deadline)?;
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => {
                thread::sleep(remaining.min(Duration::from_millis(20)))
            }
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}
