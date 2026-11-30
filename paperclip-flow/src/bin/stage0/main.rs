mod fixture;
mod gateway;
mod lifecycle;

use fixture::{Fixture, Server};
use lifecycle::Check;
use paperclip_flow::paperclip::Client;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

// Keep these ports in sync with checks/loopback.sb and checks/paperclip-config.json.
const API_PORT: u16 = 33561;
const POSTGRES_PORT: u16 = 33562;
const MCP_PORT: u16 = 33563;
// Keep this tick in sync with SCHEDULER_INTERVAL_MS in checks/run.sh.
const TICK: u64 = 15;
const WINDOW: u64 = 300;
type Result<T> = io::Result<T>;

fn api_url() -> String {
    format!("http://127.0.0.1:{API_PORT}")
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

fn fail(reason: impl Into<String>) -> io::Error {
    io::Error::other(reason.into())
}

fn check(ok: bool, reason: &str) -> Result<()> {
    if ok { Ok(()) } else { Err(fail(reason)) }
}

fn text(value: &Value, key: &str) -> Result<String> {
    value[key]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| fail(format!("missing {key}")))
}

fn array(value: &Value) -> Result<&[Value]> {
    value
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(|| fail("response is not an array"))
}

fn wait<T>(seconds: u64, what: &str, mut until: impl FnMut() -> Result<Option<T>>) -> Result<T> {
    let end = Instant::now() + Duration::from_secs(seconds);
    while Instant::now() < end {
        if let Some(found) = until()? {
            return Ok(found);
        }
        thread::sleep(Duration::from_millis(250));
    }
    Err(fail(format!("timed out waiting for {what} ({seconds}s)")))
}

static LOG: Mutex<Option<PathBuf>> = Mutex::new(None);

fn log_path() -> Result<PathBuf> {
    LOG.lock()
        .unwrap()
        .clone()
        .or_else(|| env::var_os("STAGE0_LOG").map(PathBuf::from))
        .ok_or_else(|| fail("missing STAGE0_LOG"))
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
) -> Result<(u16, Value)> {
    if record {
        let shown = if body.is_some_and(|b| b.get("credentialValues").is_some()) {
            json!({"credentialValues":"[withheld]"})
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
    Ok((response.status, response.body))
}

fn success(status: u16, value: Value) -> Result<Value> {
    check(
        (200..300).contains(&status),
        &format!("unexpected HTTP {status}"),
    )?;
    Ok(value)
}

fn send(client: &Client, method: &str, path: &str, body: Value) -> Result<Value> {
    let (status, val) = request(client, method, path, Some(&body), &[], true)?;
    success(status, val)
}

fn get(client: &Client, path: &str, record: bool) -> Result<Value> {
    let (status, val) = request(client, "GET", path, None, &[], record)?;
    success(status, val)
}

fn run_one(root: &Path, name: &str, kind: Check) -> Result<()> {
    let mut server = Server::new(root)?;
    let mut fixture = None;
    let result = (|| {
        server.start()?;
        let fixture = fixture.insert(Fixture::new(root, name)?);
        kind.run(&mut server, fixture, name)
    })();

    let stop = server.stop();
    let cleanup = fixture.as_ref().map(Fixture::cleanup).unwrap_or(Ok(()));
    let scan = if matches!(kind, Check::Gateway) {
        gateway::scan_logs(&root.join("out"))
            .and_then(|()| log("scanned out/*.log: no raw synthetic gateway credential found"))
    } else {
        Ok(())
    };

    let mut first_error = None;
    for (step, outcome) in [
        ("check", result),
        ("stop", stop),
        ("cleanup", cleanup),
        ("scan", scan),
    ] {
        if let Err(error) = outcome {
            eprintln!("{}", redact(&format!("{name}: {step}: {error}")));
            first_error.get_or_insert(error);
        }
    }
    first_error.map_or(Ok(()), Err)
}

fn main_impl() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    if let [_, option] = args.as_slice()
        && option == "--list-checks"
    {
        let names: Vec<_> = Check::ALL.iter().map(|(name, _)| *name).collect();
        println!("Available checks: {}", names.join(" "));
        return Ok(());
    }
    if let [_, action, mode, scratch, config] = args.as_slice()
        && action == "agent"
    {
        return lifecycle::agent(mode, Path::new(scratch), config);
    }

    let [_, mode, root] = args.as_slice() else {
        return Err(fail("use checks/run.sh"));
    };
    let selected = if mode == "all" {
        Check::ALL
    } else if let Some(selected) = Check::ALL.iter().find(|(name, _)| name == mode) {
        std::slice::from_ref(selected)
    } else {
        eprintln!("unknown stage-0 check; see checks/run.sh --help");
        std::process::exit(2);
    };

    let root = fs::canonicalize(root)?;
    let expected = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tmp/stage0"))?;
    check(root == expected, "refusing non-stage-0 state path")?;
    check(
        Command::new(checks_script())
            .arg("install")
            .status()?
            .success(),
        "Paperclip install failed; see out/install.log",
    )?;
    fs::create_dir_all(root.join("out"))?;

    let mut failed = false;
    for &(name, kind) in selected {
        let path = root.join(format!("out/{name}.log"));
        let file = fs::File::create(&path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        *LOG.lock().unwrap() = Some(path);

        let verdict = match run_one(&root, name, kind) {
            Ok(()) => format!("PASS {name}"),
            Err(e) => {
                failed = true;
                format!("FAIL {name}: {e}").replace(['\r', '\n'], " ")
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

fn main() {
    if let Err(e) = main_impl() {
        let message = redact(&e.to_string());
        let _ = log(&message);
        eprintln!("stage0: {message}");
        std::process::exit(1);
    }
}
