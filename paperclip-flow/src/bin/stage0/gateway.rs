use crate::{
    Result, api_url, array, board, check, contains_secret,
    fixture::{Fixture, Server},
    lifecycle::AgentMode,
    log, request, run_is_live, secret_in_argv, send, text, wait,
};
use paperclip_flow::paperclip::{Client, issue};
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

pub(super) const CREDENTIAL_VALUES_FIELD: &str = "credentialValues";
const TOOLS_FILE: &str = "tools.json";
const MCP_CALL: &str = "tools/call";
const GATEWAY_SESSIONS: &str = "/api/tool-gateway/sessions";
const GATEWAY_TOOLS: &str = "/api/tool-gateway/tools";
const GATEWAY_TOKEN_HEADER: &str = "x-paperclip-tool-gateway-token";

#[derive(Clone, Copy, PartialEq)]
enum Actor {
    A,
    B,
}

impl Actor {
    const ALL: [Self; 2] = [Self::A, Self::B];

    fn label(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
        }
    }

    fn parse(label: &str) -> Result<Self> {
        Self::ALL
            .into_iter()
            .find(|actor| actor.label() == label)
            .ok_or_else(|| io::Error::other("unknown gateway agent"))
    }

    fn create(self, f: &Fixture) -> Result<String> {
        f.agent(self.label(), AgentMode::Gateway, 80, self.label())
    }
}

struct Connection {
    label: &'static str,
    tool: &'static str,
    read_only: bool,
    access: Actor,
    expect_allowed: Option<Actor>,
}

impl Connection {
    fn path(&self) -> String {
        format!("/{}/mcp", self.label)
    }
}

// A grant from discovery does not override explicit block rules for other actors.
const CONNECTIONS: [Connection; 4] = [
    Connection {
        label: "one-read",
        tool: "read_one",
        read_only: true,
        access: Actor::A,
        expect_allowed: Some(Actor::A),
    },
    Connection {
        label: "one-write",
        tool: "write_one",
        read_only: false,
        access: Actor::A,
        expect_allowed: None,
    },
    Connection {
        label: "two-read",
        tool: "read_two",
        read_only: true,
        access: Actor::B,
        expect_allowed: None,
    },
    Connection {
        label: "two-write",
        tool: "write_two",
        read_only: false,
        access: Actor::B,
        expect_allowed: Some(Actor::B),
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
    fn start(port: u16) -> Result<Self> {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))?;
        listener.set_nonblocking(true)?;

        let stop = Arc::new(AtomicBool::new(false));
        let calls = Arc::new(Mutex::new(Vec::new()));
        let (done, calls_seen) = (stop.clone(), calls.clone());

        let thread = thread::spawn(move || {
            while !done.load(Ordering::Acquire) {
                match listener.accept() {
                    // The bind fixes the destination address, not the peer address.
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

    let Some(connection) = CONNECTIONS.iter().position(|entry| path == entry.path()) else {
        return reply(&mut stream, 404, Value::Null);
    };

    let (size, credential) = read_headers(&mut reader)?;
    if size == 0 || size > 32 * 1024 {
        return reply(&mut stream, 400, Value::Null);
    }
    let mut body = vec![0; size];
    reader.read_exact(&mut body)?;
    let rpc: Value =
        serde_json::from_slice(&body).map_err(|_| io::Error::other("invalid MCP JSON"))?;
    serve_rpc(&mut stream, calls, connection, credential, &rpc)
}

fn read_headers(reader: &mut impl BufRead) -> Result<(usize, Option<usize>)> {
    let mut size = 0;
    let mut credential = None;
    let keys = keys();
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 {
            return Err(io::Error::other("incomplete MCP headers"));
        }
        if header == "\r\n" {
            break;
        }

        let (name, value) = header
            .split_once(':')
            .ok_or_else(|| io::Error::other("invalid MCP header"))?;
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
                .map_err(|_| io::Error::other("bad MCP body length"))?;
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
    let log_method = method.replace(char::is_control, "");
    log(format!(
        "upstream connection={} method={log_method} credential={credential_label}",
        entry.label
    ))?;

    if method == MCP_CALL {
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
        MCP_CALL if rpc["params"]["name"] == entry.tool => {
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
    let fake = Fake::start(f.settings.mcp_port)?;
    server.listeners(true)?;
    let a = Actor::A.create(f)?;
    let b = Actor::B.create(f)?;

    let tool_names = CONNECTIONS
        .iter()
        .zip(keys())
        .map(|(entry, key)| connect(f, entry, &key, &a, &b))
        .collect::<Result<Vec<_>>>()?;
    fs::write(f.scratch.join(TOOLS_FILE), serde_json::to_vec(&tool_names)?)?;

    let issue_a = f.issue(
        &a,
        &format!("gateway: {} reads only account one", Actor::A.label()),
    )?;
    let issue_b = f.issue(
        &b,
        &format!("gateway: {} writes only account two", Actor::B.label()),
    )?;

    let (runs_a, runs_b) = wait(90, "both gateway commands to settle", || {
        let a = f.runs(&issue_a, false)?;
        let b = f.runs(&issue_b, false)?;
        Ok((!a.is_empty()
            && !b.is_empty()
            && !a.iter().any(run_is_live)
            && !b.iter().any(run_is_live))
        .then_some((a, b)))
    })?;

    if let Some(queue) = &f.queue {
        for (actor, issue, runs) in [(Actor::A, &issue_a, &runs_a), (Actor::B, &issue_b, &runs_b)] {
            check(
                runs.len() == 1,
                "expected one Paperclip run for the Board probe",
            )?;

            let run = text(&runs[0], "id")?;
            let task = board::task_id(&f.scratch, issue)?;
            let outcome = queue.task(issue)?;
            let state = text(&outcome, "state")?;
            let epoch = outcome["epoch"].as_u64();
            let starts = f.starts(&run)?;
            log(format!(
                "GATEWAY_QUEUE actor={} issue={issue} run={run} task={task} claim_epoch={epoch:?} state={state} command_starts={starts}",
                actor.label()
            ))?;
            check(
                state == "completed",
                &format!("OpenBoard gateway task did not complete (state {state})"),
            )?;
            check(
                epoch == Some(1),
                &format!("OpenBoard gateway claim epoch was not 1 (epoch {epoch:?})"),
            )?;
            check(
                starts == 1,
                &format!("flow-wrap did not record one gateway command start (starts {starts})"),
            )?;
        }

        check_board_bearer(f, &queue.worker_token()?, &a, &text(&runs_a[0], "id")?)?;
    }

    let a_state = f.state(&issue_a, true)?;
    let b_state = f.state(&issue_b, true)?;
    check(
        a_state[issue::STATUS] == issue::DONE && b_state[issue::STATUS] == issue::DONE,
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

    if f.queue.is_some() {
        let run = text(&runs_a[0], "id")?;
        let status = fs::read_to_string(board::owner_probe_path(&f.scratch, &run))?;
        match status.as_str() {
            "401" | "403" => log(format!("Board payload negative control: HTTP {status}"))?,
            _ if status.starts_with('2') => {
                return Err(io::Error::other(format!(
                    "Board payload could read the owner API without credentials (HTTP {status})"
                )));
            }
            _ => {
                return Err(io::Error::other(format!(
                    "Board payload owner authorization was not verified (HTTP {status})"
                )));
            }
        }
    }
    Ok(())
}

fn check_board_bearer(f: &Fixture, token: &str, agent: &str, run: &str) -> Result<()> {
    let client = Client::new(&api_url(f.settings.api_port), Some(token), Some(run))?;
    let body = json!({"companyId":f.company_id(), "agentId":agent, "runId":run});
    // A settled Paperclip run can also get 403. Require a credential rejection, not a run check.
    let status = client
        .request("POST", GATEWAY_SESSIONS, Some(&body), &[])?
        .status;
    log(format!("Board token as Paperclip bearer: HTTP {status}"))?;
    check(
        status == 401,
        "Board token was not rejected as a Paperclip bearer",
    )
}

pub(super) fn is_owner_probe_actor(label: &str) -> Result<bool> {
    Ok(Actor::parse(label)? == Actor::A)
}

pub(super) fn check_board_session(
    client: &Client,
    run: &str,
    actor: &str,
    token: &str,
) -> Result<()> {
    if !is_owner_probe_actor(actor)? {
        return Ok(());
    }
    // Keep both probes on the trusted side, using this same active run's bearer.
    let session = send(client, "POST", GATEWAY_SESSIONS, json!({"runId":run}))?;
    let valid = text(&session, "token")?;
    for (label, session, expected) in [
        ("Valid gateway session", valid.as_str(), 200),
        ("Board token as gateway session", token, 401),
    ] {
        let status = client
            .request(
                "GET",
                GATEWAY_TOOLS,
                None,
                &[(GATEWAY_TOKEN_HEADER, session)],
            )?
            .status;
        log(format!("{label}: HTTP {status}"))?;
        check(
            status == expected,
            &format!("{label}: expected HTTP {expected}, got {status}"),
        )?;
    }
    Ok(())
}

fn connect(f: &Fixture, entry: &Connection, key: &str, a: &str, b: &str) -> Result<String> {
    let label = entry.label;
    let scope = f.scope();
    let agent_id = |actor| match actor {
        Actor::A => a,
        Actor::B => b,
    };

    let port = f.settings.mcp_port;
    let connected = send(
        &f.board,
        "POST",
        &format!("{scope}/tools/apps/connect"),
        json!({
            "name":label, "link":format!("{}{}", crate::api_url(port), entry.path()), "authMode":"bearer",
            (CREDENTIAL_VALUES_FIELD):{"credentials.authorization":key}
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

    for actor in Actor::ALL
        .into_iter()
        .filter(|actor| Some(*actor) != entry.expect_allowed)
    {
        let actor = agent_id(actor);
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

pub(super) fn agent(client: &Client, run: &str, scratch: &Path, label: &str) -> Result<()> {
    let who = Actor::parse(label)?;
    let actor = who.label();

    scan_agent_input()?;
    log(format!(
        "agent {actor}: scanned complete env/argv for {} credentials: no matches",
        CONNECTIONS.len()
    ))?;
    let names: Vec<String> = serde_json::from_slice(&fs::read(scratch.join(TOOLS_FILE))?)?;
    check(
        names.len() == CONNECTIONS.len(),
        "fixture tool names do not match the configured connection count",
    )?;

    let session = send(client, "POST", GATEWAY_SESSIONS, json!({"runId":run}))?;
    let token = text(&session, "token")?;
    let extra = [(GATEWAY_TOKEN_HEADER, token.as_str())];
    let available = request(client, "GET", GATEWAY_TOOLS, None, &extra, true)?.require_success()?;
    let available = array(&available)?;

    log(format!(
        "agent {actor}: visible connection tools: {:?}",
        available
            .iter()
            .filter(|tool| tool["connectionId"].is_string())
            .filter_map(|tool| tool["name"].as_str())
            .collect::<Vec<_>>()
    ))?;

    let connections = CONNECTIONS.iter().zip(&names);
    let allowed = connections
        .clone()
        .filter(|(entry, _)| entry.expect_allowed == Some(who));
    let denied = connections
        .rev()
        .filter(|(entry, _)| entry.expect_allowed != Some(who));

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
        let response = request(
            client,
            "POST",
            "/api/tool-gateway/tools/call",
            Some(&body),
            &extra,
            true,
        )?;

        if expected {
            check(
                discovered && response.status == 200 && response.body["status"] == "completed",
                "allowed call did not complete through gateway",
            )?;
        } else {
            check(
                !discovered && response.status == 403,
                "gateway did not explicitly refuse unauthorized tool",
            )?;
        }
    }
    Ok(())
}
