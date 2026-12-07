use crate::{group::output_until, invalid};
use std::{ffi::OsStr, io, process::Command, time::Instant};

const MAX_CREDENTIAL: u64 = 4096;

/// Read one generic password of Flow's own, at most MAX_CREDENTIAL bytes. The test override
/// replaces the system command, not its arguments.
pub fn read(service: &str, deadline: Instant) -> io::Result<Option<String>> {
    let command =
        std::env::var_os("SWARM_SECURITY_CMD").unwrap_or_else(|| "/usr/bin/security".into());
    read_with(&command, service, deadline, MAX_CREDENTIAL)
}

/// Read one generic password of at most `max` bytes with `program`, which takes the arguments of
/// macOS `security`.
pub fn read_with(
    program: &OsStr,
    service: &str,
    deadline: Instant,
    max: u64,
) -> io::Result<Option<String>> {
    let mut command = Command::new(program);
    command.args(["find-generic-password", "-s", service, "-w"]);

    let (status, value) =
        output_until(&mut command, deadline, max).map_err(|error| match error.kind() {
            io::ErrorKind::InvalidData => invalid("credential unreadable"),
            _ => error,
        })?;
    match status.code() {
        Some(44) => return Ok(None),
        Some(0) => (),
        _ => return Err(invalid("credential unreadable")),
    }

    let value = String::from_utf8(value).map_err(|_| invalid("credential unreadable"))?;
    let value = value.trim_end_matches(['\r', '\n']);
    Ok((!value.is_empty()).then(|| value.to_owned()))
}
