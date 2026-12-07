#![cfg(feature = "receiver")]

mod common;

use axum::{Router, extract::Request, http::HeaderMap};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use common::TempDir;
use paperclip_flow::{proxy::Proxy, runfile};
use serde_json::json;
use std::{
    fs,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    time::timeout,
};

const RUN: &str = "7d3c6a52-1f0e-4b8a-9c2d-5e6f7a8b9c0d";
const ISSUE: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
const COMPANY: &str = "f10e0000-0000-4000-8000-000000000001";
const DEADLINE: Duration = Duration::from_secs(10);

type Seen = Arc<Mutex<Vec<(String, String, HeaderMap)>>>;

struct Setup {
    _dir: TempDir,
    state: std::path::PathBuf,
    proxy: SocketAddr,
    upstream: SocketAddr,
    seen: Seen,
}

async fn setup() -> Setup {
    let dir = TempDir::new();
    let state = dir.path().to_path_buf();
    fs::create_dir(runfile::dir(&state)).unwrap();

    let seen = Seen::default();
    let record = seen.clone();

    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let upstream_addr = upstream.local_addr().unwrap();
    // Like Paperclip, it refuses a bearer that it did not sign, here any other than `run_key`.
    let app = Router::new().fallback(move |request: Request| {
        let record = record.clone();
        async move {
            let uri = request.uri();
            let signed = request
                .headers()
                .get("authorization")
                .is_some_and(|value| *value == format!("Bearer {}", run_key()));
            record.lock().unwrap().push((
                request.method().to_string(),
                format!("{}?{}", uri.path(), uri.query().unwrap_or_default()),
                request.headers().clone(),
            ));
            let status = if signed { 200 } else { 401 };
            (
                axum::http::StatusCode::from_u16(status).unwrap(),
                [("x-upstream", "paperclip")],
                r#"{"from":"paperclip"}"#,
            )
        }
    });

    tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = listener.local_addr().unwrap();
    write_config(&state, upstream_addr, proxy);
    let server = Proxy::open(&state).unwrap();
    tokio::spawn(async move { server.serve(listener, std::future::pending()).await });

    Setup {
        _dir: dir,
        state,
        proxy,
        upstream: upstream_addr,
        seen,
    }
}

fn write_config(state: &Path, upstream: SocketAddr, proxy: SocketAddr) {
    let mut config = common::base_config();
    config["paperclip_api_url"] = format!("http://{upstream}").into();
    config["agent_api_url"] = format!("http://{proxy}").into();
    fs::write(state.join("config.json"), config.to_string()).unwrap();
}

/// One raw HTTP/1.1 request, so a test controls every header, also Host.
async fn send(proxy: SocketAddr, head: &str, body: &str) -> (u16, String) {
    let request = format!(
        "{head}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let exchange = async {
        let mut stream = TcpStream::connect(proxy).await.unwrap();
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut reply = String::new();
        stream.read_to_string(&mut reply).await.unwrap();
        reply
    };
    let reply = timeout(DEADLINE, exchange).await.expect("proxy answered");
    let status = reply[9..12].parse().unwrap();
    (status, reply)
}

/// A run JWT with `run_id` = RUN. Its made-up signature is Paperclip's to check, not the proxy's.
fn run_key() -> String {
    signed_key("made-up signature")
}

fn signed_key(signature: &str) -> String {
    let part = |text: &str| URL_SAFE_NO_PAD.encode(text);
    format!(
        "{}.{}.{}",
        part(r#"{"alg":"HS256","typ":"JWT"}"#),
        part(&json!({"sub": "agent", "run_id": RUN}).to_string()),
        part(signature),
    )
}

fn run_file(state: &Path) -> PathBuf {
    runfile::path(state, RUN).unwrap()
}

fn write_run(path: &Path, settled: serde_json::Value) {
    let run = json!({"run_id": RUN, "settled": settled});
    fs::write(path, run.to_string()).unwrap();
}

/// Paperclip trusts some headers for its host and auth checks, so only the run's own bearer and
/// the allowed headers reach it, and only for a request to flow-proxy's own Host.
#[tokio::test]
async fn only_the_run_bearer_and_allowed_headers_reach_paperclip() {
    let setup = setup().await;
    let key = run_key();
    let me = "GET /api/agents/me HTTP/1.1";

    let forged_host = format!("{me}\r\nHost: localhost:3100\r\nAuthorization: Bearer {key}");
    let (status, reply) = send(setup.proxy, &forged_host, "").await;
    assert_eq!(status, 403, "{reply}");
    assert!(setup.seen.lock().unwrap().is_empty());

    let trusted = format!(
        "{me}\r\nHost: {}\r\nAuthorization: Bearer {key}\r\nX-Paperclip-Run-Id: {RUN}\r\nX-Forwarded-Host: localhost:3100\r\nX-Paperclip-Cloud-Tenant-Token: forged\r\nCookie: session=forged",
        setup.proxy
    );
    let (status, reply) = send(setup.proxy, &trusted, "").await;
    assert_eq!(status, 200, "{reply}");

    let seen = setup.seen.lock().unwrap();
    let headers = &seen[0].2;
    assert_eq!(headers["host"], setup.upstream.to_string().as_str());
    let bearers = headers.get_all("authorization").iter().collect::<Vec<_>>();
    assert_eq!(bearers, [format!("Bearer {key}").as_str()]);
    assert_eq!(headers["x-paperclip-run-id"], RUN);
    for name in [
        "x-forwarded-host",
        "x-paperclip-cloud-tenant-token",
        "cookie",
    ] {
        assert!(headers.get(name).is_none(), "{name} reached Paperclip");
    }
}

#[tokio::test]
async fn rule_change_and_missing_bearer_never_reach_paperclip() {
    let setup = setup().await;
    let key = run_key();
    let host = setup.proxy;

    let rule_changes = [
        format!("PATCH /api/companies/{COMPANY}/tool-policies/{ISSUE}"),
        format!("POST /api/companies/{COMPANY}/agents"),
    ]
    .map(|line| {
        let head = format!("{line} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {key}");
        (head, (403, "swarm proxy: route not allowed"))
    });

    let me = format!("GET /api/agents/me HTTP/1.1\r\nHost: {host}");
    let no_single_bearer = [
        me.clone(),
        format!("{me}\r\nAuthorization: Bearer {key}\r\nAuthorization: Bearer {key}"),
    ]
    .map(|head| (head, (401, "swarm proxy: bearer required")));

    for (head, expected) in rule_changes.into_iter().chain(no_single_bearer) {
        let (status, reply) = send(setup.proxy, &head, r#"{"enabled":false}"#).await;
        assert_eq!(
            (status, reply.contains(expected.1)),
            (expected.0, true),
            "{head}: {reply}"
        );
    }

    assert!(setup.seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn issue_write_stops_when_the_run_has_ended() {
    let setup = setup().await;
    let key = run_key();
    let comment = format!(
        "POST /api/issues/{ISSUE}/comments HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json",
        setup.proxy
    );
    let body = r#"{"body":"done"}"#;
    let refused_with = async |head: &str, expected: u16, cause: &str| {
        let (status, reply) = send(setup.proxy, head, body).await;
        assert_eq!(status, expected, "{reply}");
        assert!(reply.contains(cause), "{cause}: {reply}");
    };
    let refused = async |head: &str, cause: &str| refused_with(head, 403, cause).await;

    // No run file: swarm did not start this run, so the write is refused (fail closed).
    refused(&comment, "swarm proxy: swarm did not start this run").await;
    let run = run_file(&setup.state);
    write_run(&run, json!(null));
    assert_eq!(send(setup.proxy, &comment, body).await.0, 200);

    let other_key = comment.replace(&key, "board-key-not-a-jwt");
    refused(&other_key, "swarm proxy: bearer is not a run token").await;

    // The wrapper settled but could not confirm cleanup, so the active file holds `settled`.
    let ended = json!({"outcome": "done", "cause": "exit 0"});
    write_run(&run, ended.clone());
    refused(&comment, "swarm proxy: run has ended").await;

    // A crash between the two writes leaves both files; the settled file is the truth.
    write_run(&run, json!(null));
    write_run(&runfile::settled(&run), ended);
    refused(&comment, "swarm proxy: run has ended").await;

    // A file that names another run is not this run's record.
    fs::remove_file(runfile::settled(&run)).unwrap();
    let other = json!({"run_id": "another-run", "settled": null});
    fs::write(&run, other.to_string()).unwrap();
    refused_with(&comment, 503, "swarm proxy: run file unreadable").await;

    let seen = setup.seen.lock().unwrap();
    assert_eq!(
        seen.len(),
        1,
        "only the write of the active run reached Paperclip"
    );
}

/// Owner decision m10: at most 20 new issues per run, also across a flow-proxy restart. Only a
/// create that Paperclip takes counts, so a forged token cannot use up another run's limit.
#[tokio::test]
async fn twenty_first_issue_of_a_run_is_refused_also_after_a_restart() {
    let setup = setup().await;
    write_run(&run_file(&setup.state), json!(null));
    let create = format!(
        "POST /api/companies/{COMPANY}/issues HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json",
        setup.proxy,
        run_key()
    );
    let body = r#"{"title":"child"}"#;

    let forged = create.replace(&run_key(), &signed_key("forged"));
    assert_eq!(send(setup.proxy, &forged, body).await.0, 401);
    for _ in 0..20 {
        assert_eq!(send(setup.proxy, &create, body).await.0, 200);
    }

    // A new flow-proxy on the same state, as after a restart; the agent still sends the old Host.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let restarted = listener.local_addr().unwrap();
    let server = Proxy::open(&setup.state).unwrap();
    tokio::spawn(async move { server.serve(listener, std::future::pending()).await });
    let (status, reply) = send(restarted, &create, body).await;

    assert_eq!(status, 429, "{reply}");
    assert_eq!(
        setup.seen.lock().unwrap().len(),
        21,
        "the 21st create never reached Paperclip"
    );
}
