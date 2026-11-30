use crate::{
    GATEWAY_CONNECTIONS as CONNECTIONS, Result, array, check, fail,
    fixture::{Fixture, Server},
    gateway_keys as keys, log, request, send, success, text, wait,
};
use paperclip_flow::paperclip::Client;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

const TOOLS: [&str; 4] = ["read_one", "write_one", "read_two", "write_two"];
const MCP: &str = "127.0.0.1:33563";

#[derive(Debug)]
struct Call {
    connection: usize,
    credential: Option<usize>,
}

struct Fake {
    stop: Arc<AtomicBool>,
    calls: Arc<Mutex<Vec<Call>>>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Fake {
    fn start() -> Result<Self> {
        let listener = TcpListener::bind(MCP)?;
        listener.set_nonblocking(true)?;
        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (done, calls_seen) = (stop.clone(), calls.clone());
        let thread = thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                match listener.accept() {
                    Ok((stream, peer)) if peer.ip().is_loopback() => {
                        if let Err(e) = serve(stream, &calls_seen) {
                            let _ = log(format!("fake MCP: {e}"));
                        }
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(20))
                    }
                    Err(e) => {
                        let _ = log(format!("fake MCP listener: {e}"));
                        break;
                    }
                }
            }
        });
        Ok(Self {
            stop,
            calls,
            thread: Some(thread),
        })
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = self.thread.take().unwrap().join();
    }
}

fn reply(stream: &mut TcpStream, status: u16, body: Value) -> Result<()> {
    let body = if body.is_null() {
        String::new()
    } else {
        body.to_string()
    };
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        401 => "Unauthorized",
        404 => "Not Found",
        405 => "Method Not Allowed",
        _ => "Bad Request",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
}

fn serve(mut stream: TcpStream, calls: &Mutex<Vec<Call>>) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(2)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    let mut reader = BufReader::new(&mut stream).take(64 * 1024);
    let mut first = String::new();
    reader.read_line(&mut first)?;
    let mut parts = first.split_whitespace();
    let method = parts.next();
    let path = parts.next().unwrap_or("");
    if method != Some("POST") {
        return reply(&mut stream, 405, Value::Null);
    }
    let Some(connection) = CONNECTIONS
        .iter()
        .position(|label| path == format!("/{label}/mcp"))
    else {
        return reply(&mut stream, 404, Value::Null);
    };
    let mut size = 0;
    let mut credential = None;
    let keys = keys();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 {
            return Err(fail("incomplete MCP headers"));
        }
        if header == "\r\n" {
            break;
        }
        let (name, value) = header
            .split_once(':')
            .ok_or_else(|| fail("invalid MCP header"))?;
        if name.eq_ignore_ascii_case("authorization") {
            credential = value
                .trim()
                .strip_prefix("Bearer ")
                .and_then(|v| keys.iter().position(|k| k == v));
        }
        if name.eq_ignore_ascii_case("content-length") {
            size = value
                .trim()
                .parse::<usize>()
                .map_err(|_| fail("bad MCP body length"))?;
        }
    }
    if size == 0 || size > 32 * 1024 {
        return reply(&mut stream, 400, Value::Null);
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    let rpc: Value = serde_json::from_slice(&body).map_err(|_| fail("invalid MCP JSON"))?;
    let method = rpc["method"].as_str().unwrap_or("");
    let credential_label = credential.map_or("unrecognized", |i| CONNECTIONS[i]);
    log(format!(
        "upstream connection={} method={method} credential={credential_label}",
        CONNECTIONS[connection]
    ))?;
    if method == "tools/call" {
        calls.lock().unwrap().push(Call {
            connection,
            credential,
        });
    }
    if credential != Some(connection) {
        return reply(
            &mut stream,
            401,
            json!({"error":"incorrect synthetic credential"}),
        );
    }
    let result = match method {
        "initialize" => {
            json!({"protocolVersion":rpc["params"]["protocolVersion"],"capabilities":{"tools":{}},"serverInfo":{"name":"stage0-fixture","version":"1"}})
        }
        "tools/list" => {
            json!({"tools":[{"name":TOOLS[connection],"description":"Synthetic fixture action",
            "inputSchema":{"type":"object","properties":{}},
            "annotations":{"readOnlyHint":connection % 2 == 0, "destructiveHint":false}}]})
        }
        "tools/call" if rpc["params"]["name"] == TOOLS[connection] => {
            json!({"content":[{"type":"text","text":"Synthetic tool outcome"}]})
        }
        "resources/list" => json!({"resources":[]}),
        "resources/templates/list" => json!({"resourceTemplates":[]}),
        "prompts/list" => json!({"prompts":[]}),
        "ping" => json!({}),
        x if x.starts_with("notifications/") => return reply(&mut stream, 202, Value::Null),
        _ => {
            return reply(
                &mut stream,
                200,
                json!({"jsonrpc":"2.0","id":rpc["id"],"error":{"code":-32601,"message":"Method not found"}}),
            );
        }
    };
    reply(
        &mut stream,
        200,
        json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}),
    )
}

pub(super) fn run(server: &Server, f: &Fixture) -> Result<()> {
    let fake = Fake::start()?;
    server.listeners(true)?;
    let a = f.agent("A", "gateway", 80, "A")?;
    let b = f.agent("B", "gateway", 80, "B")?;
    let mut tool_names = Vec::new();
    for (i, key) in keys().iter().enumerate() {
        let label = CONNECTIONS[i];
        let scope = f.scope();
        let connected = send(
            &f.board,
            "POST",
            &format!("{scope}/tools/apps/connect"),
            json!({
                "name":label, "link":format!("http://{MCP}/{label}/mcp"), "authMode":"bearer",
                "credentialValues":{"credentials.authorization":key}
            }),
        )?;
        let id = text(&connected, "connectionId")?;
        let entries = array(&connected["catalog"])?;
        check(
            entries.len() == 1 && entries[0]["toolName"] == TOOLS[i],
            "unexpected fake connection catalog",
        )?;
        let allowed = if i < 2 { &a } else { &b };
        send(
            &f.board,
            "POST",
            &format!("{scope}/tools/apps/{id}/finish"),
            json!({
                "enabledCatalogEntryIds":[text(&entries[0],"id")?], "askFirstCatalogEntryIds":[],
                "access":{"agentIds":[allowed]}
            }),
        )?;
        // Match the public discovery name for a short custom MCP connection.
        let application_key = text(&connected["application"], "applicationKey")?;
        let namespace = application_key
            .split(|c: char| !c.is_ascii_alphanumeric())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("-")
            .to_ascii_lowercase();
        let short_id: String = id.chars().filter(|c| *c != '-').take(8).collect();
        let name = format!("mcp.{namespace}-{short_id}:{}", TOOLS[i].replace('_', "-"));
        log(format!("fixture tool {label}: {name}"))?;
        tool_names.push(name);
        let denied: Vec<&str> = match i {
            0 => vec![&b],
            1 => vec![&a, &b],
            _ => vec![&a],
        };
        for actor in denied {
            send(
                &f.board,
                "POST",
                &format!("{scope}/tools/policies"),
                json!({
                    "name":format!("Block {label} for {actor}"), "policyType":"block", "priority":0,
                    "selectors":{"connectionId":id}, "conditions":{"actor":{"agentId":actor}}
                }),
            )?;
        }
    }
    fs::write(
        f.scratch.join("tools.json"),
        serde_json::to_vec(&tool_names)?,
    )?;
    let issue_a = f.issue(&a, "gateway: A reads only account one")?;
    let issue_b = f.issue(&b, "gateway: B writes only account two")?;
    wait(90, "both gateway commands to settle", || {
        let a = f.runs(&issue_a, false)?;
        let b = f.runs(&issue_b, false)?;
        let live = |r: &Value| r["status"] == "running" || r["status"] == "queued";
        Ok(
            (!a.is_empty() && !b.is_empty() && !a.iter().any(live) && !b.iter().any(live))
                .then_some(()),
        )
    })?;
    let a_state = f.state(&issue_a, true)?;
    let b_state = f.state(&issue_b, true)?;
    check(
        a_state["status"] == "done" && b_state["status"] == "done",
        "gateway agent did not finish with the expected policy results",
    )?;
    let calls = fake.calls.lock().unwrap();
    check(
        calls.len() == 2
            && [0, 3].iter().all(|i| {
                calls
                    .iter()
                    .any(|c| c.connection == *i && c.credential == Some(*i))
            }),
        "upstream did not see exactly one allowed call per expected credential",
    )?;
    log(format!(
        "verified upstream call credential labels: {calls:?}"
    ))?;
    drop(calls);
    drop(fake);
    Ok(())
}

pub(super) fn scan_logs(dir: &Path) -> Result<()> {
    let keys = keys();
    for entry in fs::read_dir(dir)? {
        let path = entry?.path();
        if path.is_dir() {
            scan_logs(&path)?;
        } else if path.extension().is_some_and(|e| e == "log") {
            let data = fs::read(&path)?;
            check(
                keys.iter().all(|k| !contains(&data, k)),
                "raw synthetic gateway credential found in a log",
            )?;
        }
    }
    Ok(())
}

fn contains(data: &[u8], key: &str) -> bool {
    data.windows(key.len()).any(|w| w == key.as_bytes())
}

pub(super) fn agent(client: &Client, run: &str, scratch: &Path, actor: &str) -> Result<()> {
    let keys = keys();
    let clean = env::vars_os().all(|(k, v)| {
        keys.iter().all(|secret| {
            !contains(k.as_encoded_bytes(), secret) && !contains(v.as_encoded_bytes(), secret)
        })
    }) && env::args_os().all(|v| {
        keys.iter()
            .all(|secret| !contains(v.as_encoded_bytes(), secret))
    });
    check(
        clean,
        "raw synthetic gateway credential found in agent argv or env",
    )?;
    log(format!(
        "agent {actor}: scanned complete env/argv for four credentials: no matches"
    ))?;
    let names: Vec<String> = serde_json::from_slice(&fs::read(scratch.join("tools.json"))?)?;
    check(names.len() == 4, "fixture needs four tool names")?;
    let session = send(
        client,
        "POST",
        "/api/tool-gateway/sessions",
        json!({"runId":run}),
    )?;
    let token = text(&session, "token")?;
    let extra = [("x-paperclip-tool-gateway-token", token.as_str())];
    let (status, result) = request(client, "GET", "/api/tool-gateway/tools", None, &extra, true)?;
    let available = success(status, result)?;
    let available = array(&available)?;
    log(format!(
        "agent {actor}: visible connection tools: {:?}",
        available
            .iter()
            .filter(|tool| tool["connectionId"].is_string())
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>()
    ))?;
    let (allow, deny): (usize, &[usize]) = match actor {
        "A" => (0, &[2, 1]),
        "B" => (3, &[0]),
        _ => return Err(fail("unknown gateway agent")),
    };
    for (id, expected) in std::iter::once((allow, true)).chain(deny.iter().map(|id| (*id, false))) {
        let discovered = available.iter().any(|tool| tool["name"] == names[id]);
        log(format!(
            "agent {actor}: {} discovered={discovered}, expected={expected}",
            CONNECTIONS[id]
        ))?;
        let body = json!({"tool":names[id],"parameters":{}, "timeoutMs":8000});
        let (status, result) = request(
            client,
            "POST",
            "/api/tool-gateway/tools/call",
            Some(&body),
            &extra,
            true,
        )?;
        if expected {
            check(
                discovered && status == 200 && result["status"] == "completed",
                "allowed call did not complete through gateway",
            )?;
        } else {
            check(
                !discovered && status == 403,
                "gateway did not explicitly refuse unauthorized tool",
            )?;
        }
    }
    Ok(())
}
