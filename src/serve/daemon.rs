//! Local daemon process and record handling shared by `swarm ui` and `swarm pages`.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::{Duration, Path, Write};
use std::os::unix::{
    fs::{OpenOptionsExt, PermissionsExt},
    process::CommandExt,
};
use std::{fs, io, net, process, time::Instant};

type DaemonError = Box<dyn std::error::Error>;

pub(super) fn bind_server(port: u16, name: &str) -> Result<net::TcpListener, DaemonError> {
    let listener = net::TcpListener::bind((net::Ipv4Addr::LOCALHOST, port));
    if let Err(err) = &listener
        && err.kind() == io::ErrorKind::AddrInUse
    {
        return Err(
            format!("{name}: port {port} is in use by another program; pass --port N").into(),
        );
    }
    let listener = listener?;
    listener.set_nonblocking(true)?;
    Ok(listener)
}

pub(super) fn create_record(path: &Path, contents: String) -> io::Result<()> {
    // The UI record contains the token. Do not follow a symlink or let another user read it.
    let mut options = fs::OpenOptions::new();
    let mut record = options
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    record.write_all(contents.as_bytes())
}

pub(super) fn owner_log(path: &Path) -> io::Result<fs::File> {
    // A daemon can print its token. Narrow the mode even if the file already existed.
    let mut options = fs::OpenOptions::new();
    let log = options.create(true).append(true).mode(0o600).open(path)?;
    log.set_permissions(fs::Permissions::from_mode(0o600))?;
    Ok(log)
}

pub(super) fn spawn_daemon(
    command: &mut process::Command,
    record: &Path,
    log_path: &Path,
    deadline: Option<Instant>,
    no_output: &str,
    timeout: &str,
    probe: impl Fn() -> Option<String>,
) -> Result<String, DaemonError> {
    let log = owner_log(log_path)?;
    let _ = fs::remove_file(record);
    let mut child = command
        .stdin(process::Stdio::null())
        .stdout(log.try_clone()?)
        .stderr(log)
        // A Ctrl-C in the calling terminal must not stop the daemon.
        .process_group(0)
        .spawn()?;
    let deadline = deadline.unwrap_or_else(|| Instant::now() + Duration::from_secs(15));
    while Instant::now() < deadline {
        if child.try_wait()?.is_some() {
            let output = fs::read_to_string(log_path).unwrap_or_default();
            let last = output.lines().last().unwrap_or(no_output);
            return Err(format!("{last} (log: {})", log_path.display()).into());
        }
        if let Some(url) = probe() {
            return Ok(url);
        }
        pause(deadline);
    }
    Err(format!("{timeout}; see {}", log_path.display()).into())
}

fn pause(deadline: Instant) {
    let left = deadline.saturating_duration_since(Instant::now());
    std::thread::sleep(left.min(Duration::from_millis(100)));
}

pub(super) fn wait_stopped(deadline: Instant, stopped: impl Fn() -> bool) -> bool {
    while !stopped() {
        if Instant::now() >= deadline {
            return false;
        }
        pause(deadline);
    }
    true
}

/// The caller must first check that the recorded service is still running.
pub(super) fn stop_pid(pid: i32, name: &str) -> Result<(), DaemonError> {
    // SAFETY: kill has no memory preconditions; a gone pid only returns an error.
    if unsafe { libc::kill(pid, libc::SIGTERM) } != 0 {
        let err = io::Error::last_os_error();
        return Err(format!("{name}: could not stop pid {pid}: {err}").into());
    }
    Ok(())
}
