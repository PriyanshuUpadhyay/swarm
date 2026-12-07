//! Child processes with a deadline.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::time::{Duration, Instant};

/// Which bytes count as output once the child exits but a descendant still owns a pipe.
#[derive(Clone, Copy)]
pub enum Drain {
    /// An open pipe is a timeout, even if the child has already exited.
    Eof,
    /// Read the bytes ready at exit without waiting for the pipe to close.
    Ready,
    /// If a successful child exits, kill the group at the deadline and finish reading briefly.
    AfterKill(Duration),
}

pub struct Limit {
    pub deadline: Instant,
    /// Stop the child when stdout exceeds this size.
    pub stdout_cap: Option<usize>,
    pub group: bool,
    pub capture_stdout: bool,
    pub stderr_cap: usize,
    pub drain: Drain,
    pub poll: Duration,
}

impl Limit {
    pub fn until(deadline: Instant) -> Self {
        Self {
            deadline,
            stdout_cap: None,
            group: true,
            capture_stdout: true,
            stderr_cap: usize::MAX,
            drain: Drain::Eof,
            poll: Duration::from_millis(10),
        }
    }
}

pub enum Outcome {
    Exited { output: Output, overflow: bool },
    TimedOut,
}

struct Capture {
    pipe: io::PipeReader,
    bytes: Vec<u8>,
    cap: usize,
    eof: bool,
    overflow: bool,
}

fn nonblocking(fd: &impl AsRawFd) -> io::Result<()> {
    let fd = fd.as_raw_fd();
    // SAFETY: the live descriptor belongs to the caller. The command changes only its flags.
    if unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

impl Capture {
    fn open(cap: usize) -> io::Result<(Self, Stdio)> {
        let (pipe, writer) = io::pipe()?;
        nonblocking(&pipe)?;
        let capture = Self {
            pipe,
            bytes: Vec::new(),
            cap,
            eof: false,
            overflow: false,
        };
        Ok((capture, Stdio::from(writer)))
    }

    fn drain(&mut self) -> io::Result<bool> {
        let mut buffer = [0; 8192];
        // Return to the deadline check even if a writer never stops producing output.
        for _ in 0..8 {
            if self.eof {
                return Ok(false);
            }
            match self.pipe.read(&mut buffer) {
                Ok(0) => self.eof = true,
                Ok(count) => {
                    let keep = count.min(self.cap - self.bytes.len());
                    self.bytes.extend_from_slice(&buffer[..keep]);
                    self.overflow |= keep < count;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => return Ok(false),
                Err(error) => return Err(error),
            }
        }
        Ok(!self.eof)
    }
}

fn capture(enabled: bool, cap: usize) -> io::Result<(Option<Capture>, Stdio)> {
    if !enabled {
        return Ok((None, Stdio::null()));
    }
    Capture::open(cap).map(|(stream, writer)| (Some(stream), writer))
}

/// Writes input and drains both streams without blocking the deadline check.
/// A zero capture cap on stderr discards it without opening a pipe.
pub fn run(command: &mut Command, input: Option<&[u8]>, limit: Limit) -> io::Result<Outcome> {
    let (mut stdout, out) = capture(limit.capture_stdout, limit.stdout_cap.unwrap_or(usize::MAX))?;
    if let (Some(stdout), Some(cap)) = (&mut stdout, limit.stdout_cap) {
        stdout.bytes = Vec::with_capacity(cap);
    }
    let (stderr, err) = capture(limit.stderr_cap != 0, limit.stderr_cap)?;
    let (input, stdin) = if let Some(input) = input {
        let (reader, writer) = io::pipe()?;
        nonblocking(&writer)?;
        (Some((input, writer)), Stdio::from(reader))
    } else {
        (None, Stdio::null())
    };
    if limit.group {
        command.process_group(0);
    }
    let child = command.stdin(stdin).stdout(out).stderr(err).spawn();
    // Close the command's copies of the output writers and input reader.
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let mut child = child?;
    let result = collect(&mut child, &limit, stdout, stderr, input);
    if !matches!(result, Ok(Outcome::Exited { .. })) {
        reap(&mut child, limit.group);
    }
    result
}

fn collect(
    child: &mut Child,
    limit: &Limit,
    mut stdout: Option<Capture>,
    mut stderr: Option<Capture>,
    mut input: Option<(&[u8], io::PipeWriter)>,
) -> io::Result<Outcome> {
    let mut deadline = limit.deadline;
    let mut stopped = false;
    let status = loop {
        if let Some((data, writer)) = &mut input
            && !write_ready(writer, data)
        {
            input = None;
        }
        let mut busy = false;
        for stream in [&mut stdout, &mut stderr].into_iter().flatten() {
            busy |= stream.drain()?;
        }
        if stdout.as_ref().is_some_and(|out| out.overflow) && !stopped {
            stop(child, limit.group);
            stopped = true;
        }
        let stdout_closed = stdout.as_ref().is_none_or(|out| out.eof);
        let stderr_closed = stderr.as_ref().is_none_or(|err| err.eof);
        let remaining = deadline.saturating_duration_since(Instant::now());
        match limit.drain {
            Drain::Eof | Drain::Ready => {
                if (stdout_closed && stderr_closed || matches!(limit.drain, Drain::Ready))
                    && let Some(status) = child.try_wait()?
                {
                    break status;
                }
            }
            Drain::AfterKill(grace) => {
                if let Some(success) = exited(child)? {
                    if !stopped && (stdout_closed || remaining.is_zero() || !success) {
                        stop(child, limit.group);
                        stopped = true;
                        if success && !stdout_closed {
                            deadline = Instant::now() + grace;
                        }
                        continue;
                    }
                    if success && stdout_closed || !success && stderr_closed {
                        break child.wait()?;
                    }
                    if remaining.is_zero() && stopped {
                        if success {
                            return Err(io::Error::other("adapter output unavailable"));
                        }
                        if let Some(stderr) = &mut stderr {
                            stderr.bytes.clear();
                        }
                        break child.wait()?;
                    }
                }
            }
        }
        if remaining.is_zero() {
            return Ok(Outcome::TimedOut);
        }
        if !busy {
            std::thread::sleep(remaining.min(limit.poll));
        }
    };
    // A last write may arrive between the first read and observing the exit.
    if matches!(limit.drain, Drain::Ready)
        && let Some(stderr) = &mut stderr
    {
        stderr.drain()?;
    }
    Ok(Outcome::Exited {
        overflow: stdout.as_ref().is_some_and(|out| out.overflow),
        output: Output {
            status,
            stdout: stdout.map_or_else(Vec::new, |out| out.bytes),
            stderr: stderr.map_or_else(Vec::new, |err| err.bytes),
        },
    })
}

/// Observe an exit without freeing the child's process-group ID before the group is stopped.
fn exited(child: &Child) -> io::Result<Option<bool>> {
    // SAFETY: waitid writes a siginfo_t; zeroed si_signo means no exit was available.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    let result = unsafe {
        libc::waitid(
            libc::P_PID,
            child.id(),
            &mut info,
            libc::WEXITED | libc::WNOHANG | libc::WNOWAIT,
        )
    };
    if result != 0 {
        let error = io::Error::last_os_error();
        return if error.kind() == io::ErrorKind::Interrupted {
            Ok(None)
        } else {
            Err(error)
        };
    }
    // SAFETY: a nonzero signal from WEXITED sets si_status for this child.
    Ok((info.si_signo != 0)
        .then(|| info.si_code == libc::CLD_EXITED && unsafe { info.si_status() } == 0))
}

pub(crate) fn write_ready(writer: &mut impl Write, input: &mut &[u8]) -> bool {
    for _ in 0..8 {
        if input.is_empty() {
            return false;
        }
        match writer.write(input) {
            Ok(0) => return false,
            Ok(written) => *input = &input[written..],
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return error.kind() == io::ErrorKind::WouldBlock,
        }
    }
    !input.is_empty()
}

/// Constructs one Git invocation. Callers supply run policy and environment at their boundary.
pub fn git<T>(
    root: impl AsRef<std::path::Path>,
    args: &[&str],
    run: impl FnOnce(Command) -> T,
) -> T {
    let mut command = Command::new("git");
    command.arg("-C").arg(root.as_ref()).args(args);
    run(command)
}

pub fn git_text(
    root: impl AsRef<std::path::Path>,
    args: &[&str],
    timeout: Duration,
) -> Option<String> {
    git(root, args, |mut command| {
        let output = run(&mut command, None, Limit::until(Instant::now() + timeout)).ok()?;
        match output {
            Outcome::Exited { output, .. } if output.status.success() => {
                Some(String::from_utf8(output.stdout).ok()?.trim().into())
            }
            Outcome::Exited { .. } | Outcome::TimedOut => None,
        }
    })
}

pub fn bounded_output(command: Command, timeout: Duration) -> Option<String> {
    let (success, text) = bounded_run(command, timeout)?;
    success.then_some(text)
}

pub fn bounded_run(mut command: Command, timeout: Duration) -> Option<(bool, String)> {
    match run(
        &mut command,
        None,
        Limit {
            group: false,
            stderr_cap: 0,
            poll: Duration::from_millis(2),
            ..Limit::until(Instant::now() + timeout)
        },
    )
    .ok()?
    {
        Outcome::Exited { output, .. } => Some((
            output.status.success(),
            String::from_utf8_lossy(&output.stdout).into_owned(),
        )),
        Outcome::TimedOut => None,
    }
}

pub(crate) fn wait_before(
    child: &mut Child,
    deadline: Instant,
    poll: Duration,
) -> io::Result<Option<ExitStatus>> {
    loop {
        if let Some(status) = child.try_wait()? {
            return Ok(Some(status));
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        std::thread::sleep(remaining.min(poll));
    }
}

fn stop(child: &mut Child, group: bool) {
    if group {
        kill_group(child.id() as libc::pid_t);
    }
    let _ = child.kill();
}

pub(crate) fn reap(child: &mut Child, group: bool) {
    stop(child, group);
    let _ = child.wait();
}

/// Sends SIGKILL to a child process group created with `process_group(0)`.
pub fn kill_group(group: libc::pid_t) {
    // SAFETY: callers pass the ID of the group created for their child.
    unsafe { libc::killpg(group, libc::SIGKILL) };
}

/// Reads up to `limit` bytes of an already-started child, then reaps it. Some request protocols
/// have to write to a child before starting this read.
pub(crate) fn read_stdout(
    mut child: Child,
    limit: u64,
    deadline: Instant,
) -> (
    Result<io::Result<Vec<u8>>, std::sync::mpsc::RecvTimeoutError>,
    Option<ExitStatus>,
) {
    let (sender, receiver) = std::sync::mpsc::channel();
    if let Some(stdout) = child.stdout.take() {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let result = stdout.take(limit).read_to_end(&mut bytes).map(|_| bytes);
            let _ = sender.send(result);
        });
    } else {
        let _ = sender.send(Err(io::Error::other("child has no stdout pipe")));
    }
    let response = receiver.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    let status = if response.is_ok() {
        wait_before(&mut child, deadline, Duration::from_millis(2))
            .ok()
            .flatten()
    } else {
        child.try_wait().ok().flatten()
    };
    reap(&mut child, false);
    (response, status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audit_regression_stdout_inherited_after_exit_still_has_a_deadline() {
        let mut command = Command::new("sh");
        command.args(["-c", "sleep 0.6 & printf ready"]);
        assert_eq!(bounded_run(command, Duration::from_millis(50)), None);
    }
}
