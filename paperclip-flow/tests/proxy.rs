#![cfg(feature = "receiver")]

mod common;

use axum::{
    Router,
    extract::Request,
    http::{HeaderMap, StatusCode},
};
use common::TempDir;
use paperclip_flow::{proxy::Proxy, runfile};
use serde_json::json;
use std::{
    fs,
    future::Future,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, TcpStream},
    sync::{mpsc, oneshot, watch},
    task::JoinHandle,
    time::timeout,
};

const RUN: &str = "7d3c6a52-1f0e-4b8a-9c2d-5e6f7a8b9c0d";
const ISSUE: &str = "0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0";
const COMPANY: &str = "f10e0000-0000-4000-8000-000000000001";
const CHILD: &str = r#"{"title":"child"}"#;
/// The new issues one run may make (owner decision m10).
const ISSUE_LIMIT: usize = 20;
/// Only a hang guard: every wait in these tests ends on an event.
const DEADLINE: Duration = Duration::from_secs(10);

type Seen = Arc<Mutex<Vec<(String, String, HeaderMap)>>>;

struct Setup {
    _dir: TempDir,
    state: PathBuf,
    proxy: SocketAddr,
    upstream: SocketAddr,
    seen: Seen,
    server: JoinHandle<io::Result<()>>,
}

async fn setup() -> Setup {
    let seen = Seen::default();
    let upstream = serve_upstream(signed_only(seen.clone())).await;
    start_proxy(upstream, seen, std::future::pending()).await
}

/// Like Paperclip, it refuses a bearer that it did not sign, here any other than `run_key`.
fn signed_only(seen: Seen) -> Router {
    Router::new().fallback(move |request: Request| {
        let seen = seen.clone();
        async move {
            let signed = request
                .headers()
                .get("authorization")
                .is_some_and(|value| *value == format!("Bearer {}", run_key()));

            record(&seen, &request);

            let status = if signed {
                StatusCode::OK
            } else {
                StatusCode::UNAUTHORIZED
            };
            (
                status,
                [("x-upstream", "paperclip")],
                r#"{"from":"paperclip"}"#,
            )
        }
    })
}

fn record(seen: &Seen, request: &Request) {
    let uri = request.uri();
    seen.lock().unwrap().push((
        request.method().to_string(),
        format!("{}?{}", uri.path(), uri.query().unwrap_or_default()),
        request.headers().clone(),
    ));
}

async fn serve_upstream(app: Router) -> SocketAddr {
    let upstream = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = upstream.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(upstream, app).await.unwrap() });
    address
}

async fn start_proxy(
    upstream: SocketAddr,
    seen: Seen,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> Setup {
    let dir = TempDir::new();
    let state = dir.path().to_path_buf();
    fs::create_dir(runfile::dir(&state)).unwrap();

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy = listener.local_addr().unwrap();
    write_config(&state, upstream, proxy);
    let server = serve_proxy(&state, listener, shutdown);

    Setup {
        _dir: dir,
        state,
        proxy,
        upstream,
        seen,
        server,
    }
}

fn serve_proxy(
    state: &Path,
    listener: TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> JoinHandle<io::Result<()>> {
    let server = Proxy::open(state).unwrap();
    tokio::spawn(async move { server.serve(listener, shutdown).await })
}

fn write_config(state: &Path, upstream: SocketAddr, proxy: SocketAddr) {
    let mut config = common::base_config();
    config["paperclip_api_url"] = format!("http://{upstream}").into();
    config["agent_api_url"] = format!("http://{proxy}").into();
    fs::write(state.join("config.json"), config.to_string()).unwrap();
}

fn request(head: &str, body: &str) -> String {
    format!(
        "{head}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    )
}

/// One raw HTTP/1.1 request, so a test controls every header, also Host.
async fn send(proxy: SocketAddr, head: &str, body: &str) -> (u16, String) {
    let exchange = async {
        let mut stream = TcpStream::connect(proxy).await.unwrap();
        stream
            .write_all(request(head, body).as_bytes())
            .await
            .unwrap();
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
    let part = |text: &str| common::base64url(text.as_bytes());
    format!(
        "{}.{}.{}",
        part(r#"{"alg":"HS256","typ":"JWT"}"#),
        part(&json!({"sub": "agent", "run_id": RUN}).to_string()),
        part(signature),
    )
}

/// A new issue of the run, made with the run's bearer.
fn create_head(proxy: SocketAddr) -> String {
    format!(
        "POST /api/companies/{COMPANY}/issues HTTP/1.1\r\nHost: {proxy}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json",
        run_key()
    )
}

fn run_file(state: &Path) -> PathBuf {
    runfile::path(state, RUN).unwrap()
}

/// The run's count file `runs/<run_id>.issues`; no file yet is 0.
fn issue_count(state: &Path) -> usize {
    match fs::read_to_string(run_file(state).with_extension("issues")) {
        Ok(text) => serde_json::from_str::<serde_json::Value>(&text).unwrap()["created"]
            .as_u64()
            .unwrap() as usize,
        Err(error) if error.kind() == io::ErrorKind::NotFound => 0,
        Err(error) => panic!("{error}"),
    }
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
        // It would list the agent's queued issues, which an issue write could change (m21).
        "GET /api/agents/me/inbox-lite".to_owned(),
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

/// Owner decision m21: checkout takes an issue for the run, so the proxy passes it only for the
/// run's own issue.
#[tokio::test]
async fn checkout_passes_only_for_the_run_issue() {
    let setup = setup().await;
    let run = json!({"run_id": RUN, "issue_id": ISSUE, "settled": null});
    fs::write(run_file(&setup.state), run.to_string()).unwrap();
    let checkout = |issue: &str| {
        format!(
            "POST /api/issues/{issue}/checkout HTTP/1.1\r\nHost: {}\r\nAuthorization: Bearer {}\r\nContent-Type: application/json",
            setup.proxy,
            run_key()
        )
    };

    let (status, reply) = send(setup.proxy, &checkout(ISSUE), "{}").await;
    assert_eq!(status, 200, "{reply}");
    // Another issue, such as one more issue assigned to the same agent.
    let other = "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d";
    let (status, reply) = send(setup.proxy, &checkout(other), "{}").await;
    assert_eq!(status, 403, "{reply}");
    assert!(
        reply.contains("swarm proxy: checkout is only for the run's own issue"),
        "{reply}"
    );

    let seen = setup.seen.lock().unwrap();
    let paths = seen
        .iter()
        .map(|(_, path, _)| path.as_str())
        .collect::<Vec<_>>();
    assert_eq!(paths, [format!("/api/issues/{ISSUE}/checkout?")]);
}

/// Owner decision m10: at most 20 new issues per run, also across a flow-proxy restart. Only a
/// create that Paperclip takes counts, so a forged token cannot use up another run's limit.
#[tokio::test]
async fn twenty_first_issue_of_a_run_is_refused_also_after_a_restart() {
    let setup = setup().await;
    write_run(&run_file(&setup.state), json!(null));
    let create = create_head(setup.proxy);

    let forged = create.replace(&run_key(), &signed_key("forged"));
    assert_eq!(send(setup.proxy, &forged, CHILD).await.0, 401);
    for _ in 0..ISSUE_LIMIT {
        assert_eq!(send(setup.proxy, &create, CHILD).await.0, 200);
    }

    // A new flow-proxy on the same state, as after a restart; the agent still sends the old Host.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let restarted = listener.local_addr().unwrap();
    serve_proxy(&setup.state, listener, std::future::pending());
    let (status, reply) = send(restarted, &create, CHILD).await;

    assert_eq!(status, 429, "{reply}");
    assert_eq!(
        setup.seen.lock().unwrap().len(),
        ISSUE_LIMIT + 1,
        "only the forged create and the allowed ones reached Paperclip"
    );
}

/// A Paperclip that tells the test when a create arrives and answers it only when `answer` opens,
/// as Paperclip goes on with a create after its caller has gone.
fn held_paperclip(
    seen: Seen,
    arrived: mpsc::UnboundedSender<()>,
    answer: watch::Receiver<bool>,
) -> Router {
    Router::new().fallback(move |request: Request| {
        let (seen, arrived, mut answer) = (seen.clone(), arrived.clone(), answer.clone());
        async move {
            record(&seen, &request);
            arrived.send(()).unwrap();
            answer.wait_for(|open| *open).await.unwrap();
            (StatusCode::CREATED, r#"{"id":"made"}"#)
        }
    })
}

/// A create reaches the held Paperclip, and then its client leaves before the answer.
async fn leave_during_create(proxy: SocketAddr, arrivals: &mut mpsc::UnboundedReceiver<()>) {
    let mut client = TcpStream::connect(proxy).await.unwrap();
    client
        .write_all(request(&create_head(proxy), CHILD).as_bytes())
        .await
        .unwrap();
    timeout(DEADLINE, arrivals.recv())
        .await
        .expect("the create reached Paperclip");

    // The proxy closes the connection once it sees that the client left, so the read ends after
    // the proxy has dropped its handler of this request.
    client.shutdown().await.unwrap();
    let mut reply = Vec::new();
    let _ = timeout(DEADLINE, client.read_to_end(&mut reply))
        .await
        .expect("the proxy closed the connection");
    assert!(reply.is_empty(), "{}", String::from_utf8_lossy(&reply));
}

/// m10: a create that reached Paperclip counts also when the agent's client leaves before the
/// answer, because Paperclip may still make the issue.
#[tokio::test]
async fn a_create_whose_client_leaves_still_counts() {
    let (arrived, mut arrivals) = mpsc::unbounded_channel();
    let (answer, held) = watch::channel(false);
    let seen = Seen::default();
    let upstream = serve_upstream(held_paperclip(seen.clone(), arrived, held)).await;
    let setup = start_proxy(upstream, seen, std::future::pending()).await;
    write_run(&run_file(&setup.state), json!(null));

    for _ in 0..ISSUE_LIMIT {
        leave_during_create(setup.proxy, &mut arrivals).await;
    }
    answer.send(true).unwrap();

    // Each create writes its count after Paperclip's answer, so wait for the file.
    let counted = async {
        while issue_count(&setup.state) < ISSUE_LIMIT {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    timeout(DEADLINE, counted)
        .await
        .expect("every made issue was counted");
    assert_eq!(issue_count(&setup.state), ISSUE_LIMIT);

    let (status, reply) = send(setup.proxy, &create_head(setup.proxy), CHILD).await;
    assert_eq!(status, 429, "{reply}");
    assert_eq!(setup.seen.lock().unwrap().len(), ISSUE_LIMIT);
}

/// m10, fail closed: a stop does not wait for a create whose client left, so it counts the create
/// as made, because Paperclip may still make the issue after flow-proxy has ended.
#[tokio::test]
async fn a_stop_counts_a_create_still_with_paperclip() {
    let (arrived, mut arrivals) = mpsc::unbounded_channel();
    let (_answer, held) = watch::channel(false);
    let (stop, stopped) = oneshot::channel::<()>();
    let seen = Seen::default();
    let upstream = serve_upstream(held_paperclip(seen.clone(), arrived, held)).await;
    let setup = start_proxy(upstream, seen, async {
        let _ = stopped.await;
    })
    .await;
    write_run(&run_file(&setup.state), json!(null));

    leave_during_create(setup.proxy, &mut arrivals).await;
    stop.send(()).unwrap();
    timeout(DEADLINE, setup.server)
        .await
        .expect("the proxy stopped")
        .unwrap()
        .unwrap();

    assert_eq!(issue_count(&setup.state), 1);
}
