//! Child processes with a deadline.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use std::io::{self, Read};
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
pub struct Limit {
    pub deadline: Instant,
    pub stdout_cap: Option<usize>,
    /// Keep stderr and kill descendants as well as the command itself.
    pub group: bool,
}

impl Limit {
    pub fn until(deadline: Instant) -> Self {
        Self {
            deadline,
            stdout_cap: None,
            group: true,
        }
    }

    pub fn quiet(timeout: Duration) -> Self {
        Self {
            group: false,
            ..Self::until(Instant::now() + timeout)
        }
    }
}

pub enum Outcome {
    Exited(Output, bool),
    TimedOut,
}

impl Outcome {
    pub fn success_text(self) -> Option<String> {
        match self {
            Self::Exited(output, _) if output.status.success() => {
                Some(String::from_utf8_lossy(&output.stdout).into_owned())
            }
            Self::Exited(..) | Self::TimedOut => None,
        }
    }
}

/// Waits for both captured streams and the child by the same deadline.
pub fn run(command: &mut Command, limit: Limit) -> io::Result<Outcome> {
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(if limit.group {
            Stdio::piped()
        } else {
            Stdio::null()
        });
    if limit.group {
        command.process_group(0);
    }
    let mut child = command.spawn()?;
    let result = collect(&mut child, limit);
    if !matches!(result, Ok(Outcome::Exited(..))) {
        stop(&mut child, limit.group);
        let _ = child.wait();
    }
    match result {
        Err(error) if error.kind() == io::ErrorKind::TimedOut => Ok(Outcome::TimedOut),
        result => result,
    }
}

fn collect(child: &mut Child, limit: Limit) -> io::Result<Outcome> {
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing stdout"))?;
    let output = drain(stdout, move |pipe| -> io::Result<_> {
        let mut bytes = Vec::with_capacity(limit.stdout_cap.unwrap_or(0));
        let mut pipe = pipe.take(limit.stdout_cap.map_or(u64::MAX, |cap| cap as u64));
        pipe.read_to_end(&mut bytes)?;
        let overflow = limit.stdout_cap.is_some()
            && io::copy(&mut pipe.into_inner().take(1), &mut io::sink())? != 0;
        Ok((bytes, overflow))
    });
    let errors = child.stderr.take().map(|stderr| drain(stderr, all));
    let (stdout, overflow) = receive(&output, limit.deadline).map_err(receive_error)??;
    // Signal while the child still owns the group ID, before waiting for stderr.
    if overflow {
        stop(child, limit.group);
    }
    let stderr = errors.map_or(Ok(Vec::new()), |read| {
        receive(&read, limit.deadline).map_err(receive_error)?
    })?;
    let status = wait_before(child, limit.deadline)?.ok_or(io::ErrorKind::TimedOut)?;
    Ok(Outcome::Exited(
        Output {
            status,
            stdout,
            stderr,
        },
        overflow,
    ))
}

fn receive_error(error: RecvTimeoutError) -> io::Error {
    match error {
        RecvTimeoutError::Timeout => io::ErrorKind::TimedOut.into(),
        RecvTimeoutError::Disconnected => io::Error::other(error),
    }
}

pub(crate) fn all(mut pipe: impl Read) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    pipe.read_to_end(&mut bytes)?;
    Ok(bytes)
}

pub(crate) fn drain<R: Send + 'static, T: Send + 'static>(
    pipe: R,
    read: impl FnOnce(R) -> T + Send + 'static,
) -> std::sync::mpsc::Receiver<T> {
    let (send, recv) = channel();
    std::thread::spawn(move || {
        let _ = send.send(read(pipe));
    });
    recv
}

pub(crate) fn receive<T>(
    recv: &std::sync::mpsc::Receiver<T>,
    deadline: Instant,
) -> Result<T, RecvTimeoutError> {
    recv.recv_timeout(deadline.saturating_duration_since(Instant::now()))
}

pub(crate) fn wait_before(child: &mut Child, deadline: Instant) -> io::Result<Option<ExitStatus>> {
    loop {
        let status = child.try_wait()?;
        let left = deadline.saturating_duration_since(Instant::now());
        if status.is_some() || left.is_zero() {
            return Ok(status);
        }
        std::thread::sleep(left.min(Duration::from_millis(2)));
    }
}

pub(crate) fn stop(child: &mut Child, group: bool) {
    if group {
        kill_group(child.id() as libc::pid_t);
    }
    let _ = child.kill();
}

/// Today's local date as `YYYY-MM-DD`, from `date`.
pub fn local_date() -> Result<String, String> {
    let output = Command::new("date")
        .arg("+%Y-%m-%d")
        .output()
        .map_err(|error| format!("could not read today's local date: {error}"))?;
    if !output.status.success() {
        return Err("could not read today's local date".into());
    }
    String::from_utf8(output.stdout)
        .map(|date| date.trim().to_owned())
        .map_err(|_| "could not read today's local date".into())
}

/// `YYYY-MM-DD` with four digits for the year, the form `local_date` gives.
pub fn is_date(text: &str) -> bool {
    text.len() == 10
        && text.bytes().enumerate().all(|(i, b)| {
            if i == 4 || i == 7 {
                b == b'-'
            } else {
                b.is_ascii_digit()
            }
        })
}

/// Constructs one Git invocation. Callers keep their run policy and environment.
pub fn git(root: impl AsRef<std::path::Path>, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command.arg("-C").arg(root.as_ref()).args(args);
    command
}

pub fn git_text(
    root: impl AsRef<std::path::Path>,
    args: &[&str],
    timeout: Duration,
) -> Option<String> {
    let Outcome::Exited(output, _) =
        run(&mut git(root, args), Limit::until(Instant::now() + timeout)).ok()?
    else {
        return None;
    };
    let text = String::from_utf8(output.stdout).ok()?;
    output.status.success().then(|| text.trim().into())
}

/// Reads up to `limit` bytes of the child's stdout and waits for its exit, both before `deadline`.
/// Reaps the child and kills it if needed. A status of `None` means no exit status was read.
pub(crate) fn read_stdout(
    mut child: Child,
    limit: u64,
    deadline: Instant,
) -> (
    Result<std::io::Result<Vec<u8>>, RecvTimeoutError>,
    Option<ExitStatus>,
) {
    let response = match child.stdout.take() {
        Some(stdout) => receive(&drain(stdout, move |pipe| all(pipe.take(limit))), deadline),
        None => Ok(Err(io::Error::other("child has no stdout pipe"))),
    };
    let exit_deadline = if response.is_ok() {
        deadline
    } else {
        Instant::now()
    };
    (response, wait_until(child, exit_deadline))
}

/// Waits for the child until the deadline, then kills and reaps it if it is still running.
pub(crate) fn wait_until(mut child: Child, deadline: Instant) -> Option<ExitStatus> {
    if let Ok(Some(status)) = wait_before(&mut child, deadline) {
        return Some(status);
    }
    stop(&mut child, false);
    let _ = child.wait();
    None
}

/// Sends SIGKILL to a child process group created with `process_group(0)`.
pub fn kill_group(group: libc::pid_t) {
    // SAFETY: callers pass the ID of the group created for their child.
    unsafe { libc::killpg(group, libc::SIGKILL) };
}
