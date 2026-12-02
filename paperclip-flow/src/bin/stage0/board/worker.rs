use super::{
    BOARD_PORT, FIXTURE_ROOT, LEASE_SECS, NODE_HOME, WORKER, board_endpoint, board_url,
    fixture_path, relative_work, task_id, transcript_path, transcript_root,
};
use crate::{
    Result, append_log, check, env_path, fixture::payload_env_names, lifecycle::AgentMode, log,
    text,
};
use paperclip_flow::paperclip::{Client, path_id};
use serde_json::Value;
use std::{
    env, fs,
    hash::{DefaultHasher, Hasher},
    io,
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const BOARD_ACTION: &str = "board-payload";
const TOKEN: &str = "BOARD_TOKEN";
const TOKEN_CHECK: &str = "STAGE0_BOARD_TOKEN_CHECK";
pub(crate) const AUTH_ROOT: &str = "STAGE0_BOARD_AUTH_ROOT";
pub(crate) const WORKER_LOG: &str = "board-worker.log";
pub(crate) const TOKEN_FILE: &str = ".config/openboard/agent.json";
const URL: &str = "BOARD_URL";
const PROFILE: &str = "BOARD_PROFILE";
const BIN: &str = "board-bin";
const FINGERPRINT_SEPARATOR: char = ':';

fn vb(root: &Path) -> PathBuf {
    root.join(BIN).join("node_modules/.bin/vb")
}

pub(crate) fn auth_root(root: &Path) -> Result<PathBuf> {
    fixture_path(root, AUTH_ROOT)
}

pub(super) fn worker_home(root: &Path, scratch: &Path) -> Result<PathBuf> {
    Ok(auth_root(root)?
        .join(relative_work(root, scratch)?)
        .join("worker-home"))
}

pub(super) fn worker_token(root: &Path, scratch: &Path) -> Result<String> {
    read_token(&worker_home(root, scratch)?.join(TOKEN_FILE))
}

pub(crate) fn read_token(path: &Path) -> Result<String> {
    let body: Value = serde_json::from_slice(&fs::read(path)?)?;
    let token = text(&body, "token")?;
    check(!token.is_empty(), "no OpenBoard worker token")?;
    Ok(token)
}

pub(crate) fn run(
    scratch: &Path,
    issue: &str,
    mode: AgentMode,
    config: &str,
    client: &Client,
    run: &str,
) -> Result<()> {
    let task = task_id(scratch, issue)?;
    let root = env_path(FIXTURE_ROOT)?;
    let node = env_path(NODE_HOME)?.join("node");
    let out = append_log(scratch.join(WORKER_LOG))?;

    let token = worker_token(&root, scratch)?;
    if matches!(mode, AgentMode::Gateway) && crate::gateway::is_owner_probe_actor(config)? {
        crate::gateway::probe_board_session(scratch, client, run, &token)?;
    }

    let fingerprint = token_fingerprint(&token);

    let mut command = Command::new(node);
    command
        .env_clear()
        .current_dir(scratch)
        .env("HOME", scratch)
        .env("TMPDIR", root.join("tmp"))
        .env(TOKEN, token)
        .env(TOKEN_CHECK, fingerprint)
        .env(URL, board_url()?)
        .env(PROFILE, WORKER)
        .env("DO_NOT_TRACK", "1")
        .env("NO_UPDATE_NOTIFIER", "1");

    command.args([
        vb(&root).as_os_str(),
        "tasks".as_ref(),
        "run".as_ref(),
        task.as_ref(),
        "--lease".as_ref(),
        format!("{LEASE_SECS}s").as_ref(),
        "--".as_ref(),
    ]);

    // vb passes its environment to the command. The worker token is for the queue CLI only.
    command
        .args(["/usr/bin/env", "-u", TOKEN, "-u", URL, "-u", PROFILE])
        .arg(env::current_exe()?)
        .arg(BOARD_ACTION)
        .arg(mode.label())
        .arg(scratch)
        .arg(config);

    command.stdout(out.try_clone()?).stderr(out);

    for name in payload_env_names() {
        command.env(
            name,
            env::var_os(name).ok_or_else(|| io::Error::other(format!("missing {name}")))?,
        );
    }

    check(
        command.status()?.success(),
        &format!("vb tasks run failed; see {WORKER_LOG}"),
    )
}

pub(crate) fn owner_probe_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("board-owner-probe-{run}"))
}

pub(crate) fn probe_payload_access(scratch: &Path, issue: &str, run: &str) -> Result<()> {
    let root = env_path(FIXTURE_ROOT)?;
    let transcript = transcript_path(&root, scratch)?;
    match fs::File::open(transcript) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            log("Board CLI transcript read denied to payload")?;
        }
        Ok(_) => {
            return Err(io::Error::other(
                "sandbox let the payload open the Board CLI transcript",
            ));
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(io::Error::other(
                "Board CLI transcript is missing (NotFound)",
            ));
        }
        Err(error) => {
            return Err(io::Error::other(format!(
                "could not open Board CLI transcript ({:?}): {error}",
                error.kind()
            )));
        }
    }

    let auth = transcript_root(&root)?;
    let parent = auth
        .parent()
        .ok_or_else(|| io::Error::other("Board transcript root has no parent"))?;
    match fs::rename(parent, root.join(format!("board-auth-rename-probe-{run}"))) {
        Err(error) if error.kind() == io::ErrorKind::PermissionDenied => {
            log("Board auth root rename denied to payload")?;
        }
        Ok(()) => {
            return Err(io::Error::other(
                "sandbox let the payload rename the Board auth root",
            ));
        }
        Err(error) => {
            return Err(io::Error::other(format!(
                "could not verify Board auth root rename denial ({:?}): {error}",
                error.kind()
            )));
        }
    }

    let (origin, api) = board_endpoint(crate::port(BOARD_PORT)?)?;
    let task = task_id(scratch, issue)?;
    let path = format!("{api}/messages/{}", path_id(&task)?);
    let response = Client::new(&origin, None, None)?.request("GET", &path, None, &[])?;
    log(format!(
        "Payload without Board credentials: owner task read HTTP {}",
        response.status
    ))?;
    fs::write(owner_probe_path(scratch, run), response.status.to_string())
}

fn token_hash(bytes: &[u8]) -> u64 {
    let mut hash = DefaultHasher::new();
    hash.write(bytes);
    hash.finish()
}

fn token_fingerprint(token: &str) -> String {
    let width = token.len();
    let hash = token_hash(token.as_bytes());
    format!("{width}{FINGERPRINT_SEPARATOR}{hash}")
}

fn parse_fingerprint(value: &str) -> Result<(NonZeroUsize, u64)> {
    let (width, hash) = value
        .split_once(FINGERPRINT_SEPARATOR)
        .ok_or_else(|| io::Error::other(format!("invalid {TOKEN_CHECK} format")))?;
    let width = width
        .parse()
        .map_err(|_| io::Error::other(format!("invalid {TOKEN_CHECK} width")))?;
    let hash = hash
        .parse()
        .map_err(|_| io::Error::other(format!("invalid {TOKEN_CHECK} hash")))?;
    Ok((width, hash))
}

pub(crate) fn check_payload_env() -> Result<()> {
    let value: String = crate::setting(TOKEN_CHECK)?;
    let (width, hash) = parse_fingerprint(&value)?;

    let contains_token = |value: &std::ffi::OsStr| {
        value
            .as_encoded_bytes()
            .windows(width.get())
            .any(|part| token_hash(part) == hash)
    };

    check(
        env::var_os(TOKEN).is_none()
            && env::vars_os()
                .all(|(name, value)| !contains_token(&name) && !contains_token(&value))
            && env::args_os().all(|arg| !contains_token(&arg)),
        "Board worker token found in payload argv or environment",
    )
}

pub(crate) fn checked_out_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("board-checked-out-{run}"))
}

pub(crate) fn hold_expired_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("hold-expired-{run}"))
}

pub(crate) fn finish_path(scratch: &Path, run: &str) -> PathBuf {
    scratch.join(format!("finish-{run}"))
}
