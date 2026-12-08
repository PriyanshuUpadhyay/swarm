//! The gate of a step of the agent user: the command that flow-wrap writes on it, and the
//! agent side's `exec`, which reads it and runs it.

use super::*;

/// The most names, and the longest name or value, that a payload may hold.
const MAX_ITEMS: usize = 65_536;
const MAX_ITEM: usize = 1 << 20;

/// A gated step's command, which flow-wrap writes on the gate: sudo resets the environment and
/// logs its command line, so the working folder, argv and environment, with any token, never go
/// there.
#[derive(Debug, PartialEq)]
pub struct Payload {
    pub cwd: OsString,
    pub argv: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
}

/// `cwd NUL argc NUL arg NUL... envc NUL (name NUL value NUL)...`
pub fn write_payload(
    out: &mut impl Write,
    cwd: &Path,
    argv: &[OsString],
    env: &[(OsString, OsString)],
) -> io::Result<()> {
    let mut bytes = Vec::new();
    let mut item = |value: &[u8]| {
        bytes.extend_from_slice(value);
        bytes.push(0);
    };

    item(cwd.as_os_str().as_bytes());
    item(argv.len().to_string().as_bytes());
    for arg in argv {
        item(arg.as_bytes());
    }

    item(env.len().to_string().as_bytes());
    for (name, value) in env {
        item(name.as_bytes());
        item(value.as_bytes());
    }

    out.write_all(&bytes)
}

fn read_item(input: &mut impl BufRead) -> io::Result<OsString> {
    let mut item = Vec::new();
    input.take(MAX_ITEM as u64 + 1).read_until(0, &mut item)?;
    if item.pop() != Some(0) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "payload item is cut or too long",
        ));
    }
    Ok(OsString::from_vec(item))
}

fn read_count(input: &mut impl BufRead) -> io::Result<usize> {
    read_item(input)?
        .to_str()
        .and_then(|count| count.parse().ok())
        .filter(|&count| count <= MAX_ITEMS)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "payload count is invalid"))
}

fn read_payload(input: &mut impl BufRead) -> io::Result<Payload> {
    let cwd = read_item(input)?;
    let argc = read_count(input)?;
    let argv = (0..argc)
        .map(|_| read_item(input))
        .collect::<io::Result<_>>()?;
    let envc = read_count(input)?;
    let env = (0..envc)
        .map(|_| Ok((read_item(input)?, read_item(input)?)))
        .collect::<io::Result<_>>()?;
    Ok(Payload { cwd, argv, env })
}

/// Read the payload and then the open byte from the gate, and accept only a command under
/// sandbox-exec.
fn gated_command(gate: &mut impl BufRead) -> Result<Payload, &'static str> {
    let payload = read_payload(gate).map_err(|_| "the command on the gate is invalid")?;
    if payload.argv.first().map(OsString::as_os_str) != Some(OsStr::new(SANDBOX_EXEC)) {
        return Err("the command does not start with sandbox-exec");
    }

    let mut open = [0_u8];
    if gate.read_exact(&mut open).is_err() || open[0] != GATE_OPEN {
        return Err("the startup gate failed");
    }
    Ok(payload)
}

/// Report why a gated step's command could not start, for its exit CANNOT_EXECUTE.
pub fn report_exec_error(error: &io::Error) -> ExitCode {
    match error.kind() {
        io::ErrorKind::NotFound => eprintln!("flow-wrap: command or working folder not found"),
        io::ErrorKind::PermissionDenied => {
            eprintln!("flow-wrap: command is not executable or permission was denied");
        }
        kind => eprintln!("flow-wrap: could not execute command ({kind})"),
    }
    ExitCode::from(CANNOT_EXECUTE)
}

pub(super) fn exec() -> ExitCode {
    let refuse = |cause: &str| {
        eprintln!("flow-wrap: agent side: {cause}");
        ExitCode::from(AGENT_REFUSED)
    };
    // A start with no descriptor 3, which only a direct start gives, is refused before a File
    // takes it: dropping a File of a closed descriptor aborts.
    // SAFETY: F_GETFD reads the descriptor's flags and changes nothing.
    if unsafe { libc::fcntl(GATE_FD, libc::F_GETFD) } == -1 {
        return refuse("the startup gate is not open");
    }

    // SAFETY: the gate is this process's open descriptor 3, which flow-wrap or sudo passed and
    // nothing else here owns; the reader closes it when it drops, before the exec.
    let gate = unsafe { File::from_raw_fd(GATE_FD) };
    let payload = gated_command(&mut BufReader::new(gate));
    let payload = match payload {
        Ok(payload) => payload,
        Err(cause) => return refuse(cause),
    };

    let error = Command::new(&payload.argv[0])
        .args(&payload.argv[1..])
        .env_clear()
        .envs(payload.env)
        .current_dir(payload.cwd)
        .exec();
    report_exec_error(&error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_side_runs_only_a_command_under_sandbox_exec() {
        let gated = |program: &str, open: &[u8]| {
            let mut bytes = Vec::new();
            let argv = [program, "-p", "(version 1)", "--", "/bin/true"].map(OsString::from);
            let env = [("TOKEN".into(), "secret".into())];
            write_payload(&mut bytes, Path::new("/tmp"), &argv, &env).unwrap();
            bytes.extend_from_slice(open);
            gated_command(&mut bytes.as_slice())
        };

        let accepted = gated(SANDBOX_EXEC, &[GATE_OPEN]).unwrap();
        assert_eq!(accepted.env, [("TOKEN".into(), "secret".into())]);
        assert!(gated("/bin/sh", &[GATE_OPEN]).is_err());
        // flow-wrap closed the gate, or wrote another byte, before it recorded the step.
        assert!(gated(SANDBOX_EXEC, &[]).is_err());
        assert!(gated(SANDBOX_EXEC, b"0").is_err());
    }
}
