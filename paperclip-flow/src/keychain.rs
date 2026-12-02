use crate::{invalid, time_left};
use std::{
    io::{self, Read},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

const MAX_CREDENTIAL: u64 = 4096;

/// Read one generic password. The test override replaces the system command, not its arguments.
pub fn read(service: &str, deadline: Instant) -> io::Result<Option<String>> {
    time_left(deadline)?;
    let command =
        std::env::var_os("SWARM_SECURITY_CMD").unwrap_or_else(|| "/usr/bin/security".into());

    let mut child = Command::new(command)
        .args(["find-generic-password", "-s", service, "-w"])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()?;

    let status = loop {
        let checked = child
            .try_wait()
            .and_then(|status| Ok((status, time_left(deadline)?)));
        match checked {
            Ok((Some(status), _)) => break status,
            Ok((None, remaining)) => thread::sleep(remaining.min(Duration::from_millis(5))),
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        }
    };

    match status.code() {
        Some(44) => return Ok(None),
        Some(0) => (),
        _ => return Err(invalid("credential unreadable")),
    }

    let mut value = String::new();
    child
        .stdout
        .take()
        .expect("piped stdout")
        .take(MAX_CREDENTIAL + 1)
        .read_to_string(&mut value)?;
    if value.len() as u64 > MAX_CREDENTIAL {
        return Err(invalid("credential unreadable"));
    }
    let value = value.trim_end_matches(['\r', '\n']);
    Ok((!value.is_empty()).then(|| value.to_owned()))
}
