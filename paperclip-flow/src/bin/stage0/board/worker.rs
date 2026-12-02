use super::{
    BOARD_PORT, FIXTURE_ROOT, FIXTURE_URL, LEASE_SECS, NODE_HOME, WORKER, board_api_path,
    board_url, task_id,
};
use crate::{
    API_PORT_ENV, LOG_ENV, Result, WORK_DIR, api_url, append_log, check, env_path,
    fixture::Process, lifecycle::AgentMode, log, text, wait,
};
use paperclip_flow::paperclip::{Client, adapter_env, path_id};
use serde_json::Value;
use std::{
    env, fs,
    hash::{DefaultHasher, Hasher},
    io::{self, Write},
    num::NonZeroUsize,
    path::{Path, PathBuf},
    process::Command,
};

pub(crate) const BOARD_ACTION: &str = "board-payload";
const TOKEN: &str = "BOARD_TOKEN";
const TOKEN_CHECK: &str = "STAGE0_BOARD_TOKEN_CHECK";
pub(crate) const AUTH_ROOT: &str = "STAGE0_BOARD_AUTH_ROOT";
pub(crate) const TRANSCRIPT_ROOT: &str = "STAGE0_BOARD_TRANSCRIPT_ROOT";
pub(crate) const CLI_LOG: &str = "queue-cli.out";
pub(crate) const WORKER_LOG: &str = "board-worker.log";
pub(crate) const TOKEN_FILE: &str = ".config/openboard/agent.json";
const URL: &str = "BOARD_URL";
const PROFILE: &str = "BOARD_PROFILE";
const BIN: &str = "board-bin";
const FINGERPRINT_SEPARATOR: char = ':';
const CLI_WAIT: u64 = 10;

fn vb(root: &Path) -> PathBuf {
    root.join(BIN).join("node_modules/.bin/vb")
}

pub(super) fn invoke(transcripts: &Path, label: &str, command: &mut Command) -> Result<String> {
    fs::create_dir_all(transcripts)?;
    let path = transcripts.join(CLI_LOG);
    let stdout = transcripts.join("last-cli-stdout");
    let mut log = append_log(&path)?;
    writeln!(log, "\n{label} stderr:")?;
    let mut child = Process::spawn(
        command
            .stdout(fs::File::create(&stdout)?)
            .stderr(log.try_clone()?),
    )?;
    let status = wait(CLI_WAIT, label, || child.try_wait());
    drop(child);

    let output = fs::read(&stdout)?;
    writeln!(log, "\n{label} stdout:")?;
    log.write_all(&output)?;
    fs::remove_file(stdout)?;
    let status = status?;
    check(
        status.success(),
        &format!("{label} failed ({status}); see {}", path.display()),
    )?;
    String::from_utf8(output).map_err(io::Error::other)
}

pub(crate) fn auth_root(root: &Path) -> Result<PathBuf> {
    fixture_path(root, AUTH_ROOT)
}

pub(crate) fn transcript_root(root: &Path) -> Result<PathBuf> {
    fixture_path(root, TRANSCRIPT_ROOT)
}

fn fixture_path(root: &Path, name: &str) -> Result<PathBuf> {
    let path = env_path(name)?;
    check(
        path.starts_with(root),
        &format!("{name} is outside the scratch root"),
    )?;
    Ok(path)
}

fn relative_work<'a>(root: &Path, scratch: &'a Path) -> Result<&'a Path> {
    scratch.strip_prefix(root.join(WORK_DIR)).map_err(|_| {
        io::Error::other(format!(
            "scratch folder {} is outside the fixture work directory",
            scratch.display()
        ))
    })
}

pub(super) fn worker_home(root: &Path, scratch: &Path) -> Result<PathBuf> {
    Ok(auth_root(root)?
        .join(relative_work(root, scratch)?)
        .join("worker-home"))
}

pub(crate) fn transcript_dir(root: &Path, scratch: &Path) -> Result<PathBuf> {
    Ok(transcript_root(root)?.join(relative_work(root, scratch)?))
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

    let passed = [
        adapter_env::API_KEY,
        adapter_env::API_URL,
        adapter_env::RUN_ID,
        adapter_env::AGENT_ID,
        API_PORT_ENV,
        FIXTURE_ROOT,
        FIXTURE_URL,
        BOARD_PORT,
        TRANSCRIPT_ROOT,
        LOG_ENV,
    ];

    for name in passed {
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
    let transcript = transcript_dir(&root, scratch)?.join(CLI_LOG);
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

    let origin = api_url(crate::port(BOARD_PORT)?);
    let url = board_url()?;
    let api = board_api_path(&url, &origin)?;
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
