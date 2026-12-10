//! Shared short-lived request-folder handoff primitives for permission and question dialogs.
//! Each request owns one `0700` UUIDv7 folder under `<root>/runs/<session>/<kind>/<id>/`.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use serde::{Serialize, de::DeserializeOwned};
use std::fs;
use std::io::Write;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(crate) type Error = Box<dyn std::error::Error>;

pub(crate) fn uuid_component<'a>(id: &'a str, kind: &str) -> Result<&'a str, Error> {
    if uuid::Uuid::parse_str(id)
        .is_ok_and(|uuid| uuid.to_string() == id && uuid.get_version_num() == 7)
    {
        Ok(id)
    } else {
        Err(format!("swarm: bad {kind} request or session id").into())
    }
}

pub(crate) fn requests_dir(root: &Path, session: &str, kind: &str) -> Result<PathBuf, Error> {
    Ok(root
        .join("runs")
        .join(uuid_component(session, kind)?)
        .join(kind))
}

pub(crate) fn request_dir(
    root: &Path,
    session: &str,
    kind: &str,
    id: &str,
) -> Result<PathBuf, Error> {
    Ok(requests_dir(root, session, kind)?.join(uuid_component(id, kind)?))
}

pub(crate) fn optional_file(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(crate) fn publish(folder: &Path, name: &str, value: &impl Serialize) -> Result<(), Error> {
    let path = folder.join(format!("{name}.tmp"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;

    file.write_all(&serde_json::to_vec(value)?)?;
    drop(file);
    fs::rename(path, folder.join(name))?;

    Ok(())
}

/// Create a `0700` request folder and atomically publish `request.json`; remove the folder on failure.
pub(crate) fn create_and_publish<T: Serialize>(
    root: &Path,
    session: &str,
    kind: &str,
    id: &str,
    request: &T,
) -> Result<(), Error> {
    let folder = request_dir(root, session, kind, id)?;

    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;

    if let Err(error) = publish(&folder, "request.json", request) {
        let _ = fs::remove_dir_all(&folder);
        return Err(error);
    }

    Ok(())
}

/// Read every `(id, payload)` request under `<root>/runs/<session>/<kind>/`, newest UUIDv7 first.
pub(crate) fn list_requests<T: DeserializeOwned>(
    root: &Path,
    session: &str,
    kind: &str,
    id_of: impl Fn(&T) -> &str,
) -> Result<Vec<T>, Error> {
    let entries = match fs::read_dir(requests_dir(root, session, kind)?) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };

    let mut out = Vec::new();
    for entry in entries {
        let entry = entry?;
        match entry.file_type() {
            Ok(ft) if ft.is_dir() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }

        let id = entry.file_name().to_string_lossy().into_owned();
        uuid_component(&id, kind)?;

        let Some(bytes) = optional_file(&entry.path().join("request.json"))? else {
            continue;
        };

        let request: T = serde_json::from_slice(&bytes)?;
        if id_of(&request) != id {
            return Err(format!("swarm: {kind} request identity changed").into());
        }
        out.push(request);
    }

    out.sort_by(|a, b| id_of(b).cmp(id_of(a)));
    Ok(out)
}

/// Take an exclusive `O_EXCL` claim and atomically publish `answer.json`.
/// Removes `claim` if `publish` fails so the request is never left stuck without an answer.
pub(crate) fn claim_and_publish<T: Serialize>(
    folder: &Path,
    answer: &T,
    stale_error: impl Fn() -> Error,
) -> Result<(), Error> {
    let claim_path = folder.join("claim");

    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&claim_path)
        .map_err(|error| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound
            ) {
                stale_error()
            } else {
                error.into()
            }
        })?;

    if let Err(error) = publish(folder, "answer.json", answer) {
        let _ = fs::remove_file(&claim_path);
        return Err(error);
    }

    Ok(())
}

pub(crate) fn remove_request(
    root: &Path,
    session: &str,
    kind: &str,
    id: &str,
) -> Result<(), Error> {
    let folder = request_dir(root, session, kind, id)?;

    match fs::remove_dir_all(folder) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}
