use crate::{
    group::{output_until, output_until_stopped, wait_child as wait},
    invalid, time_left,
};
use std::{
    ffi::OsStr,
    io::{self, Write},
    path::Path,
    process::{Command, Stdio},
    time::Instant,
};

const MAX_CREDENTIAL: u64 = 4096;
/// `dump-keychain` lists the attributes of every item in the search list, so its size grows with
/// the owner's items; this cap only stops a list without end.
const MAX_KEYCHAIN_LIST: u64 = 16 * 1024 * 1024;
/// More items of one service than this means a delete does not take effect.
const MAX_ITEMS: usize = 16;
/// `security`'s exit status when no item matches.
const ITEM_NOT_FOUND: i32 = 44;

fn security() -> Command {
    Command::new(
        std::env::var_os("SWARM_SECURITY_CMD").unwrap_or_else(|| "/usr/bin/security".into()),
    )
}

/// `keychain` when it names a file. With a keychain file that does not exist, `security -i`
/// writes to the default keychain, so no call passes a missing one on.
fn file(keychain: Option<&Path>) -> io::Result<Option<&Path>> {
    match keychain {
        Some(path) if !path.is_file() => Err(invalid("keychain file cannot be used")),
        keychain => Ok(keychain),
    }
}

/// Read one generic password of Flow's own, at most MAX_CREDENTIAL bytes. The test override
/// replaces the system command, not its arguments.
pub fn read(service: &str, deadline: Instant) -> io::Result<Option<String>> {
    read_in(service, None, deadline)
}

/// `read`, in one keychain file instead of the search list.
pub fn read_in(
    service: &str,
    keychain: Option<&Path>,
    deadline: Instant,
) -> io::Result<Option<String>> {
    let keychain = file(keychain)?;
    let mut command = security();
    command.args(["find-generic-password", "-s", service, "-w"]);
    command.args(keychain);
    read_command(command, deadline, MAX_CREDENTIAL, &|| false)
}

/// Whether a generic password of `service` exists, in one keychain file or the search list. It
/// reads only the attributes, never the value, and discards them.
pub fn exists(service: &str, keychain: Option<&Path>, deadline: Instant) -> io::Result<bool> {
    let keychain = file(keychain)?;
    time_left(deadline)?;

    let mut child = security()
        .args(["find-generic-password", "-s", service])
        .args(keychain)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    match wait(&mut child, deadline)?.code() {
        Some(0) => Ok(true),
        Some(ITEM_NOT_FOUND) => Ok(false),
        _ => Err(invalid("credential unreadable")),
    }
}

/// Read one generic password of at most `max` bytes with `program`, which takes the arguments of
/// macOS `security`. The read ends as soon as `stopped` returns true.
pub fn read_with(
    program: &OsStr,
    service: &str,
    deadline: Instant,
    max: u64,
    stopped: &dyn Fn() -> bool,
) -> io::Result<Option<String>> {
    let mut command = Command::new(program);
    command.args(["find-generic-password", "-s", service, "-w"]);
    read_command(command, deadline, max, stopped)
}

fn read_command(
    mut command: Command,
    deadline: Instant,
    max: u64,
    stopped: &dyn Fn() -> bool,
) -> io::Result<Option<String>> {
    let (status, value) =
        output_until_stopped(&mut command, deadline, max, stopped).map_err(|error| match error
            .kind()
        {
            io::ErrorKind::InvalidData => invalid("credential unreadable"),
            _ => error,
        })?;
    match status.code() {
        Some(ITEM_NOT_FOUND) => return Ok(None),
        Some(0) => (),
        _ => return Err(invalid("credential unreadable")),
    }

    let value = String::from_utf8(value).map_err(|_| invalid("credential unreadable"))?;
    let value = value.trim_end_matches(['\r', '\n']);
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

/// `security -i` reads each value in double quotes, which cannot hold `"`, `\` or a line break.
fn quotable(value: &str) -> bool {
    !value.is_empty()
        && !value
            .chars()
            .any(|c| matches!(c, '"' | '\\') || c.is_control())
}

/// Whether `store` can take `secret`: no `"`, `\` or control character, at most MAX_CREDENTIAL
/// bytes.
pub fn storable(secret: &str) -> bool {
    quotable(secret) && secret.len() as u64 <= MAX_CREDENTIAL
}

/// Make `account`'s item the only generic password of `service`, holding `secret`. The item is
/// added or changed in place first, and only then are items of other accounts deleted, so a read
/// never finds no item. The secret goes on `security -i`'s stdin, never in argv. `security -i`
/// exits 0 also when its command fails, so the caller reads the item back.
pub fn store(
    service: &str,
    account: &str,
    secret: &str,
    keychain: Option<&Path>,
    deadline: Instant,
) -> io::Result<()> {
    if !quotable(service) || !quotable(account) || !storable(secret) {
        return Err(invalid(
            "credential has a character or length that Keychain cannot take",
        ));
    }

    let keychain = file(keychain)?;
    let path = keychain
        .map(|keychain| {
            keychain
                .to_str()
                .filter(|path| quotable(path))
                .ok_or_else(|| invalid("keychain file cannot be used"))
        })
        .transpose()?;
    let mut line =
        format!("add-generic-password -U -a \"{account}\" -s \"{service}\" -w \"{secret}\"");
    if let Some(path) = path {
        line.push_str(&format!(" \"{path}\""));
    }
    line.push('\n');

    time_left(deadline)?;
    let mut child = security()
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?;
    let written = child
        .stdin
        .take()
        .expect("piped stdin")
        .write_all(line.as_bytes());

    let status = wait(&mut child, deadline)?;
    written?;
    if !status.success() {
        return Err(invalid("Keychain refused the item"));
    }

    for other in other_accounts(service, account, keychain, deadline)? {
        delete_items(service, Some(&other), keychain, deadline)?;
    }
    Ok(())
}

/// The accounts of `service`'s items other than `account`. `security` has no search that leaves
/// one account out, so this reads the attribute list of `dump-keychain` (it holds no secret).
fn other_accounts(
    service: &str,
    account: &str,
    keychain: Option<&Path>,
    deadline: Instant,
) -> io::Result<Vec<String>> {
    let mut command = security();
    command.arg("dump-keychain").args(keychain);
    let (status, text) =
        output_until(&mut command, deadline, MAX_KEYCHAIN_LIST).map_err(|error| {
            match error.kind() {
                io::ErrorKind::InvalidData => invalid("Keychain list too long"),
                _ => error,
            }
        })?;
    if !status.success() {
        return Err(invalid("Keychain list unreadable"));
    }

    let mut others = Vec::new();
    for item in String::from_utf8_lossy(&text).split("keychain: ") {
        let attribute = |name: &str| {
            let prefix = format!("\"{name}\"<blob>=");
            item.lines()
                .find_map(|line| line.trim().strip_prefix(&prefix))
        };
        if attribute("svce") != Some(&format!("\"{service}\"")) {
            continue;
        }

        let other = match attribute("acct") {
            Some("<NULL>") => String::new(),
            Some(value) => value
                .strip_prefix('"')
                .and_then(|value| value.strip_suffix('"'))
                .ok_or_else(|| {
                    invalid("Keychain has an item of this service with an unnamed account")
                })?
                .to_owned(),
            None => String::new(),
        };

        if other != account && !others.contains(&other) {
            others.push(other);
        }
    }
    Ok(others)
}

/// Delete every generic password of `service`.
pub fn delete(service: &str, keychain: Option<&Path>, deadline: Instant) -> io::Result<()> {
    delete_items(service, None, file(keychain)?, deadline)
}

/// Delete the items of `service`, of one account or of all. `security` deletes one item per call.
fn delete_items(
    service: &str,
    account: Option<&str>,
    keychain: Option<&Path>,
    deadline: Instant,
) -> io::Result<()> {
    for _ in 0..MAX_ITEMS {
        time_left(deadline)?;
        let mut child = security()
            .args(["delete-generic-password", "-s", service])
            .args(account.map(|account| ["-a", account]).into_iter().flatten())
            .args(keychain)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;

        match wait(&mut child, deadline)?.code() {
            Some(0) => (),
            Some(ITEM_NOT_FOUND) => return Ok(()),
            _ => break,
        }
    }

    Err(invalid("credential cannot be deleted"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn a_missing_keychain_file_is_refused_before_security_runs() {
        let missing = Some(Path::new("/nonexistent/test.keychain-db"));
        let deadline = Instant::now() + Duration::from_secs(5);
        let refused = |result: io::Result<()>| {
            result.is_err_and(|error| error.to_string() == "keychain file cannot be used")
        };

        assert!(refused(read_in("swarm-test", missing, deadline).map(drop)));
        assert!(refused(exists("swarm-test", missing, deadline).map(drop)));
        assert!(refused(store("swarm-test", "a", "s", missing, deadline)));
        assert!(refused(delete("swarm-test", missing, deadline)));
    }
}
