mod fixture;
mod gateway;
mod lifecycle;

use fixture::{Fixture, Server};
use paperclip_flow::paperclip::Client;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

const GATEWAY_CONNECTIONS: [&str; 4] = ["one-read", "one-write", "two-read", "two-write"];

fn gateway_keys() -> [String; 4] {
    GATEWAY_CONNECTIONS.map(|label| {
        format!(
            "{}-{}-{:x}-{}",
            "synthetic-stage0", label, 8149_u32, "fixture"
        )
    })
}

fn redact(line: &str) -> String {
    gateway_keys()
        .iter()
        .fold(line.to_owned(), |line, key| line.replace(key, "[withheld]"))
}

const API: &str = "http://127.0.0.1:33561";
const CHECKS: &[&str] = &["kill", "hang", "restart", "free", "exit0", "gateway"];
const TICK: u64 = 15;
const WINDOW: u64 = 300;
type Result<T> = io::Result<T>;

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

fn response_summary(body: &Value) -> Value {
    if let Some(rows) = body.as_array() {
        return json!(rows.iter().map(response_summary).collect::<Vec<_>>());
    }
    let fields = [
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
    let mut summary = serde_json::Map::new();
    for name in fields {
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

fn main_impl() -> Result<()> {
    let args: Vec<_> = env::args().collect();
    if let [_, action, mode, scratch, config] = args.as_slice()
        && action == "agent"
    {
        return lifecycle::agent(mode, Path::new(scratch), config);
    }
    let [_, mode, root] = args.as_slice() else {
        return Err(fail("use checks/run.sh"));
    };
    let root = fs::canonicalize(root)?;
    let expected = fs::canonicalize(Path::new(env!("CARGO_MANIFEST_DIR")).join("../tmp/stage0"))?;
    check(root == expected, "refusing non-stage-0 state path")?;
    let names: Vec<&str> = if mode == "all" {
        CHECKS.to_vec()
    } else if CHECKS.contains(&mode.as_str()) {
        vec![mode]
    } else {
        return Err(fail("unknown stage-0 check"));
    };
    fs::create_dir_all(root.join("out"))?;
    let mut failed = false;
    for name in names {
        let path = root.join(format!("out/{name}.log"));
        let file = fs::File::create(&path)?;
        file.set_permissions(fs::Permissions::from_mode(0o600))?;
        *LOG.lock().unwrap() = Some(path);
        let verdict = (|| {
            let mut server = Server::new(&root)?;
            let mut fixture = None;
            let result = (|| {
                server.start()?;
                fixture = Some(Fixture::new(&root, name)?);
                lifecycle::run_check(&mut server, fixture.as_ref().unwrap(), name)
            })();
            let stop = server.stop();
            let cleanup = fixture.as_ref().map(Fixture::cleanup).unwrap_or(Ok(()));
            let scan = if name == "gateway" {
                gateway::scan_logs(&root.join("out")).and_then(|()| {
                    log("scanned out/*.log: no raw synthetic gateway credential found")
                })
            } else {
                Ok(())
            };
            stop.and(cleanup).and(scan).and(result)
        })();
        let verdict = match verdict {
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
