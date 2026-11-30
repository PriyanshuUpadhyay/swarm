use crate::{
    MCP_PORT, Result, array, check, contains_secret, fail,
    fixture::{Fixture, Server},
    log, request, secret_in_argv, send, success, text, wait,
};
use paperclip_flow::paperclip::Client;
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, BufReader, Read, Write},
    net::{Ipv4Addr, TcpListener, TcpStream},
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::Duration,
};

#[derive(Clone, Copy, PartialEq)]
enum Actor {
    A,
    B,
}

struct Connection {
    label: &'static str,
    tool: &'static str,
    read_only: bool,
    access: Actor,
    blocked: &'static [Actor],
    expect_allowed: Option<Actor>,
    expect_denied: Option<Actor>,
}

// The probe expectations are independent of the permissions sent to Paperclip.
const CONNECTIONS: [Connection; 4] = [
    Connection {
        label: "one-read",
        tool: "read_one",
        read_only: true,
        access: Actor::A,
        blocked: &[Actor::B],
        expect_allowed: Some(Actor::A),
        expect_denied: Some(Actor::B),
    },
    Connection {
        label: "one-write",
        tool: "write_one",
        read_only: false,
        access: Actor::A,
        blocked: &[Actor::A, Actor::B],
        expect_allowed: None,
        expect_denied: Some(Actor::A),
    },
    Connection {
        label: "two-read",
        tool: "read_two",
        read_only: true,
        access: Actor::B,
        blocked: &[Actor::A],
        expect_allowed: None,
        expect_denied: Some(Actor::A),
    },
    Connection {
        label: "two-write",
        tool: "write_two",
        read_only: false,
        access: Actor::B,
        blocked: &[Actor::A],
        expect_allowed: Some(Actor::B),
        expect_denied: None,
    },
];

pub(super) fn keys() -> [String; CONNECTIONS.len()] {
    // Build these synthetic values at runtime so the credential scan does not flag the fixtures.
    CONNECTIONS.map(|connection| {
        format!(
            "{}-{}-{:x}-{}",
            "synthetic-stage0", connection.label, 8149_u32, "fixture"
        )
    })
}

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
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, MCP_PORT))?;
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
    stream.set_nonblocking(false)?;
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
        .position(|entry| path == format!("/{}/mcp", entry.label))
    else {
        return reply(&mut stream, 404, Value::Null);
    };

    let (size, credential) = read_headers(&mut reader)?;
    if size == 0 || size > 32 * 1024 {
        return reply(&mut stream, 400, Value::Null);
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    let rpc: Value = serde_json::from_slice(&body).map_err(|_| fail("invalid MCP JSON"))?;
    serve_rpc(&mut stream, calls, connection, credential, &rpc)
}

fn read_headers(reader: &mut impl BufRead) -> Result<(usize, Option<usize>)> {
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
    Ok((size, credential))
}

fn serve_rpc(
    stream: &mut TcpStream,
    calls: &Mutex<Vec<Call>>,
    connection: usize,
    credential: Option<usize>,
    rpc: &Value,
) -> Result<()> {
    let method = rpc["method"].as_str().unwrap_or("");
    let entry = &CONNECTIONS[connection];
    let credential_label = credential.map_or("unrecognized", |i| CONNECTIONS[i].label);
    log(format!(
        "upstream connection={} method={method} credential={credential_label}",
        entry.label
    ))?;

    if method == "tools/call" {
        calls.lock().unwrap().push(Call {
            connection,
            credential,
        });
    }
    if credential != Some(connection) {
        return reply(
            stream,
            401,
            json!({"error":"incorrect synthetic credential"}),
        );
    }

    let result = match method {
        "tools/list" => {
            json!({"tools":[{"name":entry.tool,"description":"Synthetic fixture action",
            "inputSchema":{"type":"object","properties":{}},
            "annotations":{"readOnlyHint":entry.read_only, "destructiveHint":false}}]})
        }
        "tools/call" if rpc["params"]["name"] == entry.tool => {
            json!({"content":[{"type":"text","text":"Synthetic tool outcome"}]})
        }

        _ => {
            return reply(
                stream,
                200,
                json!({"jsonrpc":"2.0","id":rpc["id"],"error":{"code":-32601,"message":"Method not found"}}),
            );
        }
    };

    reply(
        stream,
        200,
        json!({"jsonrpc":"2.0","id":rpc["id"],"result":result}),
    )
}

pub(super) fn run(server: &Server, f: &Fixture) -> Result<()> {
    let fake = Fake::start()?;
    server.listeners(true)?;
    let a = f.agent("A", "gateway", 80, "A")?;
    let b = f.agent("B", "gateway", 80, "B")?;

    let tool_names = CONNECTIONS
        .iter()
        .zip(keys())
        .map(|(entry, key)| connect(f, entry, &key, &a, &b))
        .collect::<Result<Vec<_>>>()?;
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
    let mut expected = CONNECTIONS
        .iter()
        .enumerate()
        .filter(|(_, entry)| entry.expect_allowed.is_some());
    check(
        calls.len() == expected.clone().count()
            && expected.all(|(i, _)| {
                calls
                    .iter()
                    .any(|c| c.connection == i && c.credential == Some(i))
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

fn connect(f: &Fixture, entry: &Connection, key: &str, a: &str, b: &str) -> Result<String> {
    let label = entry.label;
    let scope = f.scope();
    let agent_id = |actor| match actor {
        Actor::A => a,
        Actor::B => b,
    };
    let connected = send(
        &f.board,
        "POST",
        &format!("{scope}/tools/apps/connect"),
        json!({
            "name":label, "link":format!("http://127.0.0.1:{MCP_PORT}/{label}/mcp"), "authMode":"bearer",
            "credentialValues":{"credentials.authorization":key}
        }),
    )?;

    let id = text(&connected, "connectionId")?;
    let entries = array(&connected["catalog"])?;
    check(
        entries.len() == 1 && entries[0]["toolName"] == entry.tool,
        "unexpected fake connection catalog",
    )?;
    send(
        &f.board,
        "POST",
        &format!("{scope}/tools/apps/{id}/finish"),
        json!({
            "enabledCatalogEntryIds":[text(&entries[0],"id")?], "askFirstCatalogEntryIds":[],
            "access":{"agentIds":[agent_id(entry.access)]}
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
    let name = format!(
        "mcp.{namespace}-{short_id}:{}",
        entry.tool.replace('_', "-")
    );
    log(format!("fixture tool {label}: {name}"))?;

    for actor in entry.blocked {
        let actor = agent_id(*actor);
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
    Ok(name)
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
                keys.iter().all(|k| !contains_secret(&data, k)),
                "raw synthetic gateway credential found in a log",
            )?;
        }
    }
    Ok(())
}

fn scan_agent_input() -> Result<()> {
    let keys = keys();
    let clean = env::vars_os().all(|(k, v)| {
        keys.iter().all(|secret| {
            !contains_secret(k.as_encoded_bytes(), secret)
                && !contains_secret(v.as_encoded_bytes(), secret)
        })
    }) && keys.iter().all(|secret| !secret_in_argv(secret));
    check(
        clean,
        "raw synthetic gateway credential found in agent argv or env",
    )
}

pub(super) fn agent(client: &Client, run: &str, scratch: &Path, actor: &str) -> Result<()> {
    scan_agent_input()?;
    log(format!(
        "agent {actor}: scanned complete env/argv for four credentials: no matches"
    ))?;
    let names: Vec<String> = serde_json::from_slice(&fs::read(scratch.join("tools.json"))?)?;
    check(
        names.len() == CONNECTIONS.len(),
        "fixture needs four tool names",
    )?;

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

    let who = match actor {
        "A" => Actor::A,
        "B" => Actor::B,
        _ => return Err(fail("unknown gateway agent")),
    };
    let connections = CONNECTIONS.iter().zip(&names);
    let allowed = connections
        .clone()
        .filter(|(entry, _)| entry.expect_allowed == Some(who));
    let denied = connections
        .rev()
        .filter(|(entry, _)| entry.expect_denied == Some(who));

    for ((entry, name), expected) in allowed
        .map(|item| (item, true))
        .chain(denied.map(|item| (item, false)))
    {
        let discovered = available.iter().any(|tool| tool["name"] == *name);
        log(format!(
            "agent {actor}: {} discovered={discovered}, expected={expected}",
            entry.label
        ))?;

        let body = json!({"tool":name,"parameters":{}, "timeoutMs":8000});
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
