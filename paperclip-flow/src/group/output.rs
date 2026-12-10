//! Run a command to its end or a deadline and keep its bounded output.

use super::OUTPUT_POLL;
use crate::{invalid, time_left};
use std::{
    io::{self, Read},
    os::{fd::OwnedFd, unix::net::UnixStream},
    process::{Child, Command, ExitStatus, Stdio},
    thread,
    time::Instant,
};

/// Run a command with no stdin and no stderr, and keep at most `max` bytes of its stdout.
/// It reads stdout while it waits, so output over `max` is `InvalidData` at once, and the
/// deadline also covers a pipe that a leftover process holds open. On any error the command is
/// killed; a process that it started itself and that left its stdout open keeps running.
pub fn output_until(
    command: &mut Command,
    deadline: Instant,
    max: u64,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    output_until_stopped(command, deadline, max, &|| false)
}

/// `output_until`, with the command's stderr in the same kept output as its stdout, for a
/// command whose error text names the cause of its failure.
pub fn output_and_errors_until(
    command: &mut Command,
    deadline: Instant,
    max: u64,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    run_until(command, deadline, max, &|| false, true)
}

/// `output_until`, which also ends as soon as `stopped` returns true: the command is killed and
/// the error is `Interrupted`.
pub fn output_until_stopped(
    command: &mut Command,
    deadline: Instant,
    max: u64,
    stopped: &dyn Fn() -> bool,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    run_until(command, deadline, max, stopped, false)
}

/// Run `command` bounded by `deadline`, `max`, and `stopped`, and parse stdout as JSON on exit 0.
pub fn json_output_until_stopped(
    command: &mut Command,
    deadline: Instant,
    max: u64,
    stopped: &dyn Fn() -> bool,
) -> Option<serde_json::Value> {
    match output_until_stopped(command, deadline, max, stopped) {
        Ok((status, output)) if status.success() => serde_json::from_slice(&output).ok(),
        _ => None,
    }
}

/// Run `program` with `args`, bounded by `deadline`, `max`, and `stopped`, and parse JSON stdout.
pub fn swarm_json(
    program: &std::path::Path,
    args: &[&str],
    deadline: Instant,
    max: u64,
    stopped: &dyn Fn() -> bool,
) -> Option<serde_json::Value> {
    let mut command = Command::new(program);
    command.args(args);
    json_output_until_stopped(&mut command, deadline, max, stopped)
}

fn run_until(
    command: &mut Command,
    deadline: Instant,
    max: u64,
    stopped: &dyn Fn() -> bool,
    errors: bool,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    time_left(deadline)?;
    let (mut stdout, writer) = UnixStream::pair()?;
    stdout.set_nonblocking(true)?;
    let stderr = if errors {
        Stdio::from(OwnedFd::from(writer.try_clone()?))
    } else {
        Stdio::null()
    };
    let child = command
        .stdin(Stdio::null())
        .stdout(OwnedFd::from(writer))
        .stderr(stderr)
        .spawn();
    // The command keeps its copies of the write end until they are replaced; EOF needs all
    // closed.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = child?;

    let result = collect(&mut child, &mut stdout, deadline, stopped, max);
    if result.is_err() {
        let _ = child.kill();
        let _ = child.wait();
    }
    result
}

fn collect(
    child: &mut Child,
    stdout: &mut UnixStream,
    deadline: Instant,
    stopped: &dyn Fn() -> bool,
    max: u64,
) -> io::Result<(ExitStatus, Vec<u8>)> {
    let (mut output, mut buffer, mut open) = (Vec::new(), [0; 8192], true);

    loop {
        if stopped() {
            return Err(io::ErrorKind::Interrupted.into());
        }

        if open {
            match stdout.read(&mut buffer) {
                Ok(0) => open = false,
                Ok(count) => {
                    output.extend_from_slice(&buffer[..count]);

                    if output.len() as u64 > max {
                        return Err(invalid("command output is too long"));
                    }
                    continue;
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => {}
                Err(error) => return Err(error),
            }
        }

        if !open && let Some(status) = child.try_wait()? {
            return Ok((status, output));
        }
        thread::sleep(time_left(deadline)?.min(OUTPUT_POLL));
    }
}
