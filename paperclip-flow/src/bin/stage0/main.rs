mod board;
mod fixture;
mod gateway;
mod lifecycle;
mod scan;
mod tree;

use fixture::{Fixture, Server};
use lifecycle::Check;
use paperclip_flow::{
    cli,
    paperclip::{Client, Response},
};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    num::NonZeroU16,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    str::FromStr,
    sync::Mutex,
    thread,
    time::{Duration, Instant, SystemTime, SystemTimeError, UNIX_EPOCH},
};

const API_PORT_ENV: &str = "STAGE0_API_PORT";
const AGENT_ACTION: &str = "agent";
const LOG_ENV: &str = "STAGE0_LOG";
const LOG_EXTENSION: &str = "log";
const WORK_DIR: &str = "work";
const RUNNING_STATUS: &str = "running";
type Result<T> = io::Result<T>;

#[derive(Clone, Copy)]
struct Settings {
    api_port: u16,
    postgres_port: u16,
    mcp_port: u16,
    board_port: Option<u16>,
    tick_secs: u64,
}

impl Settings {
    fn load(board: bool) -> Result<Self> {
        let tick_ms: u32 = setting("STAGE0_SCHEDULER_INTERVAL_MS")?;
        check(
            tick_ms > 0 && tick_ms.is_multiple_of(1000),
            "scheduler interval must be a positive number of whole seconds for flow-watchdog",
        )?;

        Ok(Self {
            api_port: port(API_PORT_ENV)?,
            postgres_port: port("STAGE0_POSTGRES_PORT")?,
            mcp_port: port("STAGE0_MCP_PORT")?,
            board_port: board.then(|| port(board::BOARD_PORT)).transpose()?,
            tick_secs: u64::from(tick_ms / 1000),
        })
    }
}

fn setting<T: FromStr>(name: &str) -> Result<T> {
    env::var(name)
        .map_err(|_| io::Error::other(format!("missing {name}; use checks/run.sh")))?
        .parse()
        .map_err(|_| io::Error::other(format!("invalid {name}; use checks/run.sh")))
}

fn env_path(name: &str) -> Result<PathBuf> {
    env::var_os(name)
        .map(PathBuf::from)
        .ok_or_else(|| io::Error::other(format!("missing {name}; use checks/run.sh")))
}

fn out_dir(root: &Path) -> PathBuf {
    root.join("out")
}

fn out_log(root: &Path, stem: &str) -> PathBuf {
    out_dir(root).join(stem).with_extension(LOG_EXTENSION)
}

fn append_log(path: impl AsRef<Path>) -> Result<fs::File> {
    fs::OpenOptions::new().create(true).append(true).open(path)
}

fn port(name: &str) -> Result<u16> {
    setting::<NonZeroU16>(name).map(NonZeroU16::get)
}

fn api_url(port: u16) -> String {
    format!("http://127.0.0.1:{port}")
}

fn checks_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("checks/run.sh")
}

fn contains_secret(data: &[u8], key: &str) -> bool {
    !key.is_empty() && data.windows(key.len()).any(|w| w == key.as_bytes())
}

fn secret_in_argv(key: &str) -> bool {
    env::args_os().any(|arg| contains_secret(arg.as_encoded_bytes(), key))
}

fn redact(line: &str) -> String {
    gateway::keys()
        .iter()
        .fold(line.to_owned(), |line, key| line.replace(key, "[withheld]"))
}

fn scratch_nonce() -> std::result::Result<u128, SystemTimeError> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
}

#[derive(Debug)]
struct Inconclusive(String);

impl std::fmt::Display for Inconclusive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Inconclusive {}

fn inconclusive(reason: impl Into<String>) -> io::Error {
    io::Error::other(Inconclusive(reason.into()))
}

#[derive(PartialEq, Eq)]
enum ErrorVerdict {
    Inconclusive,
    Fail,
}

impl std::fmt::Display for ErrorVerdict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Inconclusive => "INCONCLUSIVE",
            Self::Fail => "FAIL",
        })
    }
}

fn error_verdict(error: &io::Error) -> ErrorVerdict {
    if error
        .get_ref()
        .is_some_and(|cause| cause.is::<Inconclusive>())
    {
        ErrorVerdict::Inconclusive
    } else {
        ErrorVerdict::Fail
    }
}

fn check(ok: bool, reason: &str) -> Result<()> {
    if ok {
        Ok(())
    } else {
        Err(io::Error::other(reason))
    }
}

fn text(value: &Value, key: &str) -> Result<String> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| io::Error::other(format!("missing {key}")))
}

fn array(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| io::Error::other("response is not an array"))
}

fn wait<T>(seconds: u64, what: &str, mut until: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        if let Some(found) = until()? {
            return Ok(found);
        }
        thread::sleep(Duration::from_millis(250));
    }
    Err(io::Error::new(
        io::ErrorKind::TimedOut,
        format!("timed out waiting for {what} ({seconds}s)"),
    ))
}

static LOG: Mutex<Option<PathBuf>> = Mutex::new(None);

fn log_path() -> Result<PathBuf> {
    LOG.lock()
        .unwrap()
        .clone()
        .map_or_else(|| env_path(LOG_ENV), Ok)
}

fn log(line: impl AsRef<str>) -> Result<()> {
    let mut out = fs::OpenOptions::new().append(true).open(log_path()?)?;
    let mut line = redact(line.as_ref());
    line.push('\n');
    out.write_all(line.as_bytes())
}

const RESPONSE_LOG_FIELDS: &[&str] = &[
    "id",
    "identifier",
    "status",
    "code",
    "reasonCode",
    "error",
    "version",
    "issueId",
    "assigneeAgentId",
    "checkoutRunId",
    "executionRunId",
    "exitCode",
    "signal",
    "errorCode",
    "retryOfRunId",
    "finishedAt",
    "body",
    "action",
    "accepted",
    "observedRunId",
    "requestId",
    "stale",
    "diagnosis",
];

fn response_summary(body: &Value) -> Value {
    if let Some(rows) = body.as_array() {
        return json!(rows.iter().map(response_summary).collect::<Vec<_>>());
    }

    let mut summary = serde_json::Map::new();
    for &name in RESPONSE_LOG_FIELDS {
        if let Some(value) = body.get(name).filter(|v| !v.is_object() && !v.is_array()) {
            summary.insert(name.into(), value.clone());
        }
    }

    if let Some(reason) = body["contextSnapshot"].get("wakeReason") {
        summary.insert("wakeReason".into(), reason.clone());
    }
    Value::Object(summary)
}

fn request(
    client: &Client,
    method: &str,
    path: &str,
    body: Option<&Value>,
    headers: &[(&str, &str)],
    record: bool,
) -> Result<Response> {
    if record {
        let fields = gateway::CREDENTIAL_VALUES_FIELD;
        let shown = if body.is_some_and(|b| b.get(fields).is_some()) {
            json!({(fields):"[withheld]"})
        } else {
            body.cloned().unwrap_or(Value::Null)
        };
        log(format!("{method} {path} {shown}"))?;
    }

    let response = client.request(method, path, body, headers)?;
    if record {
        log(format!(
            "HTTP {} {}",
            response.status,
            response_summary(&response.body)
        ))?;
    }
    Ok(response)
}

fn run_is_live(row: &Value) -> bool {
    matches!(row["status"].as_str(), Some(RUNNING_STATUS | "queued"))
}

fn send(client: &Client, method: &str, path: &str, body: Value) -> Result<Value> {
    request(client, method, path, Some(&body), &[], true)?.require_success()
}

fn get(client: &Client, path: &str, record: bool) -> Result<Value> {
    request(client, "GET", path, None, &[], record)?.require_success()
}

fn run_one(root: &Path, name: &str, kind: Check, settings: Settings) -> Result<Option<String>> {
    let mut server = Server::new(root, settings)?;
    let mut fixture = None;
    let result = (|| {
        server.start()?;
        let fixture = fixture.insert(Fixture::new(root, name, settings)?);
        kind.run(&mut server, fixture, name)
    })();

    let stop = server.stop();
    let cleanup = fixture.as_ref().map(Fixture::cleanup).unwrap_or(Ok(()));
    let stop_queue = fixture
        .as_mut()
        .and_then(|fixture| fixture.queue.as_mut())
        .map(board::Queue::stop)
        .unwrap_or(Ok(()));
    let mut detail = None;
    let scan = if matches!(kind, Check::Gateway) {
        scan::gateway_logs(root, fixture.as_ref()).map(|note| detail = Some(note))
    } else {
        Ok(())
    };

    let mut first_error = None;
    for (step, outcome) in [
        ("check", result),
        ("stop", stop),
        ("cleanup", cleanup),
        ("stop Board", stop_queue),
        ("scan", scan),
    ] {
        if let Err(error) = outcome {
            eprintln!("{}", redact(&format!("{name}: {step}: {error}")));

            if first_error.as_ref().is_none_or(|first| {
                error_verdict(first) == ErrorVerdict::Inconclusive
                    && error_verdict(&error) == ErrorVerdict::Fail
            }) {
                first_error = Some(error);
            }
        }
    }

    first_error.map_or(Ok(detail), Err)
}

fn list_checks() {
    let names: Vec<_> = Check::ALL.iter().map(|(name, _)| *name).collect();
    println!("Available checks: {}", names.join(" "));
    println!("Board mode also supports {}.", Check::BOARD_ONLY.0);
}

fn usage() {
    println!("Usage: stage0 all|<check> SCRATCH_ROOT");
    println!("Run checks/run.sh to set up the scratch environment.");
    list_checks();
}

fn main_impl() -> Result<()> {
    let args: Vec<_> = env::args().collect();

    if let [_, option] = args.as_slice() {
        if cli::is_help(option.as_ref()) {
            usage();
            return Ok(());
        }
        if option == "--list-checks" {
            list_checks();
            return Ok(());
        }
    }

    if let [_, action, mode, scratch, config] = args.as_slice()
        && (action == AGENT_ACTION || action == board::BOARD_ACTION)
    {
        return lifecycle::agent(
            lifecycle::AgentMode::parse(mode)?,
            Path::new(scratch),
            config,
            action == board::BOARD_ACTION,
        );
    }

    let [_, mode, root] = args.as_slice() else {
        return Err(io::Error::other("use checks/run.sh"));
    };
    let board_mode = env::var("STAGE0_BOARD").as_deref() == Ok("1");
    let Some(checks) = checks_to_run(mode, board_mode) else {
        eprintln!("unknown stage-0 check; see checks/run.sh {}", cli::HELP);
        std::process::exit(2);
    };

    let root = fs::canonicalize(root)?;
    let expected = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join(if board_mode {
        "../tmp/stage0-board"
    } else {
        "../tmp/stage0"
    }))?;
    check(root == expected, "refusing non-stage-0 state path")?;
    let settings = Settings::load(board_mode)?;

    check(
        Command::new(checks_script())
            .arg("install")
            .status()?
            .success(),
        "scratch tool install failed; see out/install.log and out/board-install.log (Board mode)",
    )?;
    fs::create_dir_all(out_dir(&root))?;

    let mut failed = false;
    for (name, kind) in checks {
        let path = out_log(&root, name);
        let file = fs::File::create(&path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        *LOG.lock().unwrap() = Some(path);

        let verdict = match run_one(&root, name, kind, settings) {
            Ok(Some(detail)) => format!("PASS {name}: {detail}"),
            Ok(None) => format!("PASS {name}"),
            Err(e) => {
                failed = true;
                format!("{} {name}: {e}", error_verdict(&e)).replace(['\r', '\n'], " ")
            }
        };

        log(&verdict)?;
        println!("{}", redact(&verdict));
    }
    if failed {
        std::process::exit(1);
    }
    Ok(())
}

fn checks_to_run(mode: &str, board_mode: bool) -> Option<Vec<(&'static str, Check)>> {
    if mode == "all" {
        Some(
            Check::ALL
                .iter()
                .copied()
                .filter(|(_, kind)| !board_mode || !matches!(kind, Check::Tree))
                .collect(),
        )
    } else if mode == Check::BOARD_ONLY.0 && board_mode {
        Some(vec![Check::BOARD_ONLY])
    } else {
        Check::ALL
            .iter()
            .find(|(name, _)| *name == mode)
            .map(|check| vec![*check])
    }
}

fn main() {
    if let Err(e) = main_impl() {
        let message = redact(&e.to_string());
        let _ = log(&message);
        eprintln!("stage0: {message}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_all_excludes_the_standalone_tree_check() {
        let names = |mode, board| {
            checks_to_run(mode, board)
                .unwrap()
                .into_iter()
                .map(|(name, _)| name)
                .collect::<Vec<_>>()
        };
        let standalone = names("all", false);
        assert_eq!(names("tree", false), ["tree"]);
        assert!(standalone.contains(&"tree"));
        assert_eq!(
            names("all", true),
            standalone
                .into_iter()
                .filter(|name| *name != "tree")
                .collect::<Vec<_>>()
        );
    }
}
