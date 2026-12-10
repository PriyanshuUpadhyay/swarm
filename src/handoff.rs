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
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

pub(crate) type Error = Box<dyn std::error::Error>;

pub(crate) const REQUEST_FILE: &str = "request.json";
pub(crate) const ANSWER_FILE: &str = "answer.json";
pub(crate) const CLAIM_FILE: &str = "claim";

/// Result of attempting to claim a request folder and publish an answer.
pub(crate) enum ClaimOutcome {
    Claimed,
    AlreadyClaimed,
}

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

fn publish(folder: &Path, name: &str, value: &impl Serialize) -> Result<(), Error> {
    let text = serde_json::to_string(value)?;
    crate::paths::replace_text(&folder.join(name), &text, 0o600, Error::from, |_| Ok(()))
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

    if let Err(error) = publish(&folder, REQUEST_FILE, request) {
        let _ = fs::remove_dir_all(&folder);
        return Err(error);
    }

    Ok(())
}

/// Read every request under `<root>/runs/<session>/<kind>/`, newest UUIDv7 first (so a fresh
/// request outranks an earlier delivered dialog). When `skip_invalid` is true, stray folders,
/// unparsable files, and mismatched ids are skipped rather than failing the whole session scan.
pub(crate) fn list_requests<T: DeserializeOwned>(
    root: &Path,
    session: &str,
    kind: &str,
    skip_invalid: bool,
    id_of: impl Fn(&T) -> &str,
) -> Result<Vec<T>, Error> {
    let entries = match fs::read_dir(requests_dir(root, session, kind)?) {
        Ok(entries) => entries,
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
            ) =>
        {
            return Ok(Vec::new());
        }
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
        if let Err(error) = uuid_component(&id, kind) {
            if skip_invalid {
                continue;
            }
            return Err(error);
        }

        let bytes = match optional_file(&entry.path().join(REQUEST_FILE)) {
            Ok(Some(bytes)) => bytes,
            Ok(None) => continue,
            Err(_) if skip_invalid => continue,
            Err(error) => return Err(error),
        };

        let request: T = match serde_json::from_slice(&bytes) {
            Ok(request) => request,
            Err(_) if skip_invalid => continue,
            Err(error) => return Err(error.into()),
        };
        if id_of(&request) != id {
            if skip_invalid {
                continue;
            }
            return Err(format!("swarm: {kind} request identity changed").into());
        }
        out.push(request);
    }

    out.sort_by(|a, b| id_of(b).cmp(id_of(a)));
    Ok(out)
}

/// Take an exclusive `O_EXCL` claim and atomically publish `answer.json`.
/// Removes `claim` if `publish` fails so a later attempt can still answer the request.
pub(crate) fn claim_and_publish<T: Serialize>(
    folder: &Path,
    answer: &T,
) -> Result<ClaimOutcome, Error> {
    let claim_path = folder.join(CLAIM_FILE);

    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&claim_path)
    {
        Ok(_) => {}
        Err(error)
            if matches!(
                error.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound
            ) =>
        {
            return Ok(ClaimOutcome::AlreadyClaimed);
        }
        Err(error) => return Err(error.into()),
    }

    if let Err(error) = publish(folder, ANSWER_FILE, answer) {
        let _ = fs::remove_file(&claim_path);
        return Err(error);
    }

    Ok(ClaimOutcome::Claimed)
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
