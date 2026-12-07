//! The gated start of a step: flow-wrap starts it in a new session behind a gate, records it,
//! and then opens the gate. A step of the agent user reads its command on the gate.

use super::*;

pub(crate) const EXEC_GATED: &str = "--exec-gated";
// The fixed descriptor numbers that a gated step gets, in one place, because spawn_gated moves
// each one in turn and two equal numbers would leave only the last: the gate (GATE_FD), git's
// https login for github.com (the push only), and `publish.lock`, so the lock outlives a
// flow-wrap that dies (the push only).
pub(crate) const TOKEN_FD: i32 = 4;
pub(crate) const LOCK_FD: i32 = 5;
const CANNOT_EXECUTE: u8 = 127;

fn report_start_error(reason: &'static str, error: io::Error) -> &'static str {
    eprintln!("{PROGRAM}: {reason} ({})", error.kind());
    reason
}

/// A process that flow-wrap starts behind the gate, in a new session: the agent's command, the
/// bundle step and the push. With no controlling terminal it cannot open the owner's terminal
/// through /dev/tty, and its session leader leads its group, so the group stop reaches it.
pub(crate) struct Gated<'a> {
    /// Whether it runs as the agent user: sudo starts flow-wrap's agent side, which reads the
    /// command, its working folder and environment from the gate, so none of them is in sudo's
    /// argv, environment or log (Phase 1c, Decision 3). Only the gate reaches it.
    pub(crate) as_agent: bool,
    /// The command, with its `sandbox-exec` start.
    pub(crate) command: &'a [OsString],
    /// Its whole environment.
    pub(crate) env: &'a [(OsString, OsString)],
    pub(crate) cwd: &'a Path,
    pub(crate) stdin: Stdio,
    pub(crate) stdout: Stdio,
    pub(crate) stderr: Stdio,
    /// Descriptors that it gets at fixed numbers, as `(open descriptor, number)`.
    pub(crate) fds: Vec<(RawFd, RawFd)>,
}

/// The most descriptors that a gated process gets at fixed numbers, with the gate.
const MAX_FDS: usize = 3;
/// Above every fixed number, for the copies made before the moves; low, so a small descriptor
/// limit still allows it.
const FD_FLOOR: RawFd = 10;

pub(crate) fn spawn_gated(gated: Gated) -> Result<(Child, UnixStream), &'static str> {
    let (mut gate, receiver) = UnixStream::pair().map_err(|error| {
        report_start_error("command could not start: socket pair failed", error)
    })?;
    let mut fds = [(-1, -1); MAX_FDS];
    if gated.fds.len() >= MAX_FDS || gated.as_agent && !gated.fds.is_empty() {
        return Err("command could not start: too many descriptors");
    }
    fds[0] = (receiver.as_raw_fd(), GATE_FD);
    fds[1..=gated.fds.len()].copy_from_slice(&gated.fds);

    let mut child = gated_start(&gated)?;
    child
        .stdin(gated.stdin)
        .stdout(gated.stdout)
        .stderr(gated.stderr);

    // SAFETY: the child only calls setsid, fcntl and dup2, which are async-signal-safe, on
    // descriptors that are open through spawn, and touches no memory it allocates.
    unsafe {
        child.pre_exec(move || {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }

            // Copy each descriptor above every fixed number first, so no move overwrites a
            // descriptor that a later move reads. The copies close at exec.
            let mut copies = [-1; MAX_FDS];
            for (copy, (fd, _)) in copies.iter_mut().zip(fds) {
                if fd >= 0 {
                    *copy = libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, FD_FLOOR);
                    if *copy == -1 {
                        return Err(io::Error::last_os_error());
                    }
                }
            }

            for (copy, (_, number)) in copies.into_iter().zip(fds) {
                if copy >= 0 && libc::dup2(copy, number) == -1 {
                    return Err(io::Error::last_os_error());
                }
            }
            Ok(())
        })
    };

    let mut child = child
        .spawn()
        .map_err(|error| report_start_error("command could not start: spawn failed", error))?;
    drop(receiver);

    if gated.as_agent {
        // The agent side reads the payload at once; a sudo that refuses closes the gate, so the
        // write fails or the step exits.
        let sent = gate
            .set_write_timeout(Some(PAYLOAD_TIMEOUT))
            .and_then(|()| {
                agent_user::write_payload(&mut gate, gated.cwd, gated.command, gated.env)
            });
        if let Err(error) = sent {
            let _ = child.kill();
            let _ = child.wait();
            return Err(report_start_error(
                "command could not start: the agent user did not take the command",
                error,
            ));
        }
    }
    Ok((child, gate))
}

/// How long the agent side may take to read its payload.
const PAYLOAD_TIMEOUT: Duration = Duration::from_secs(10);

/// The start of a gated step, before its standard streams and descriptors: the agent side with
/// no environment, or this flow-wrap's gated exec of the command.
fn gated_start(gated: &Gated) -> Result<Command, &'static str> {
    if gated.as_agent {
        let start = agent_user::start_argv().map_err(|error| {
            report_start_error(
                "command could not start: agent user start unavailable",
                error,
            )
        })?;
        let mut command = Command::new(&start[0]);
        command.args(&start[1..]).current_dir("/").env_clear();
        return Ok(command);
    }

    let program = env::current_exe().map_err(|error| {
        report_start_error(
            "command could not start: wrapper executable unavailable",
            error,
        )
    })?;
    let mut command = Command::new(program);
    command
        .arg(EXEC_GATED)
        .args(gated.command)
        .current_dir(gated.cwd)
        .env_clear()
        .envs(gated.env.iter().map(|(name, value)| (name, value)));
    Ok(command)
}

/// Let a gated process run its command.
pub(crate) fn release(gate: &mut impl Write) -> io::Result<()> {
    gate.write_all(&[GATE_OPEN])
}

/// The push's gated start, which runs as the owner; a step of the agent user starts through
/// `agent_user::agent_side` instead.
pub(crate) fn exec_gated(command: Vec<OsString>) -> ExitCode {
    let Some((program, args)) = command.split_first() else {
        eprintln!("flow-wrap: gated command is missing");
        return ExitCode::from(CANNOT_EXECUTE);
    };

    let mut ready = 0_u8;
    // SAFETY: read accepts an invalid descriptor and the buffer holds one writable byte.
    let count = unsafe { libc::read(GATE_FD, (&mut ready as *mut u8).cast(), 1) };
    if count != 1 || ready != GATE_OPEN {
        eprintln!("flow-wrap: command startup gate failed");
        return ExitCode::from(CANNOT_EXECUTE);
    }

    // SAFETY: this internal child owns the startup descriptor and no longer needs it.
    unsafe {
        libc::close(GATE_FD);
    }

    let error = Command::new(program).args(args).exec();
    match error.kind() {
        io::ErrorKind::NotFound => eprintln!("flow-wrap: command not found"),
        io::ErrorKind::PermissionDenied => {
            eprintln!("flow-wrap: command is not executable or permission was denied");
        }
        kind => eprintln!("flow-wrap: could not execute command ({kind})"),
    }
    ExitCode::from(CANNOT_EXECUTE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_step_start_holds_no_command_or_environment() {
        let secret = OsString::from("token-that-only-the-box-may-see");
        let command = [
            OsString::from(agent_user::SANDBOX_EXEC),
            OsString::from("--"),
            secret.clone(),
        ];
        let env = [(OsString::from("CLAUDE_CODE_OAUTH_TOKEN"), secret.clone())];
        let gated = Gated {
            as_agent: true,
            command: &command,
            env: &env,
            cwd: Path::new("/tmp"),
            stdin: Stdio::null(),
            stdout: Stdio::null(),
            stderr: Stdio::null(),
            fds: Vec::new(),
        };

        let start = gated_start(&gated).ok().unwrap();
        assert!(start.get_args().all(|arg| arg != secret));
        assert_eq!(start.get_envs().count(), 0);
        assert_eq!(
            start.get_args().collect::<Vec<_>>()[start.get_args().len() - 2..],
            [agent_user::AS_AGENT, "exec"]
        );
    }
}
