//! `flow-proxy`: the agent's only route to Paperclip (build plan Phase 2, `state/proxy.md`).
//!
//! It passes the gateway and issue routes that an agent needs, only with a bearer, and refuses an
//! issue write once the run's file says the run ended. Paperclip checks the bearer itself.

use crate::{
    base64::base64_text,
    paperclip::{explicit_loopback_origin, http_authority},
    runfile::{self, field, invalid_config},
    single_header, uuid_shape,
};
use axum::{
    Router,
    body::{Body, Bytes, to_bytes},
    extract::{Request, State},
    http::{HeaderName, HeaderValue, Method, StatusCode, header, request::Parts},
    response::{IntoResponse, Response},
};
use http_body_util::LengthLimitError;
use issues::{IssueLimit, Place};
use std::{
    future::Future,
    io,
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio::net::TcpListener;

mod issues;

const MAX_BODY: usize = 8 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const CALL_TIMEOUT: Duration = Duration::from_secs(300);
/// The agent's client sends its whole body at once on loopback, so a slow body is a stuck client.
const BODY_TIMEOUT: Duration = Duration::from_secs(10);
const AGENT_API_URL: &str = "agent_api_url";
const RUN_ENDED: &str = "swarm proxy: run has ended";
const RUN_UNREADABLE: &str = "swarm proxy: run file unreadable";
/// A 503 comes from a swarm file that cannot be read now, so a short wait is enough.
const RETRY_UNAVAILABLE_SECS: u64 = 5;

/// Request headers that go to Paperclip. Every other header stays here, because Paperclip trusts
/// some of them (`x-forwarded-host`, `x-paperclip-cloud-*`) for its host and auth checks.
const FORWARD: [HeaderName; 5] = [
    header::AUTHORIZATION,
    header::CONTENT_TYPE,
    header::ACCEPT,
    HeaderName::from_static("x-paperclip-run-id"),
    // Paperclip reads the gateway session only from this header on the two tool routes.
    HeaderName::from_static("x-paperclip-tool-gateway-token"),
];

const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

#[derive(Clone, Copy, PartialEq)]
enum Route<'a> {
    /// Passes in any run state; Paperclip checks the run itself.
    Open,
    /// Passes only while the run's file says the run is active.
    IssueWrite,
    /// An issue write that makes a new issue; it also counts against the run's limit.
    IssueCreate,
    /// An issue write that takes this issue for the run; it passes only for the run's own issue.
    Checkout(&'a str),
}

fn route<'a>(method: &Method, path: &'a str) -> Option<Route<'a>> {
    let parts = path.strip_prefix("/api/")?.split('/').collect::<Vec<_>>();

    let route = match (method.as_str(), parts.as_slice()) {
        ("POST", ["tool-gateway", "sessions"])
        | ("GET", ["tool-gateway", "tools"])
        | ("POST", ["tool-gateway", "tools", "call"])
        | ("GET", ["agents", "me"])
        | ("GET", ["agents", "me", "inbox-lite"]) => Route::Open,

        ("GET", ["issues", issue])
        | ("GET", ["issues", issue, "comments"])
        | ("GET", ["issues", issue, "heartbeat-context"])
            if is_uuid(issue) =>
        {
            Route::Open
        }

        ("PATCH", ["issues", issue]) | ("POST", ["issues", issue, "comments"])
            if is_uuid(issue) =>
        {
            Route::IssueWrite
        }
        ("POST", ["issues", issue, "checkout"]) if is_uuid(issue) => Route::Checkout(issue),
        ("POST", ["companies", company, "issues"]) if is_uuid(company) => Route::IssueCreate,
        _ => return None,
    };

    Some(route)
}

/// A lowercase UUID, as the tested proxy (`[0-9a-f-]{36}`) and Paperclip's IDs use.
fn is_uuid(part: &str) -> bool {
    uuid_shape(part, |byte| {
        byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)
    })
}

/// A refusal that ends the request; Paperclip gets no call.
type Refusal = Response;

/// The run of an issue write, from its active run file.
struct ActiveRun {
    path: PathBuf,
    /// `deadline_unix_secs`: the end of the run's own time limit.
    deadline: Option<u64>,
    issue_id: Option<String>,
}

pub struct Proxy {
    state: PathBuf,
    listen: SocketAddr,
    host: String,
    upstream: String,
    client: reqwest::Client,
    issues: IssueLimit,
}

impl Proxy {
    /// Read the listen and upstream addresses from `config.json`. A missing or bad one is an error.
    pub fn open(state: &Path) -> io::Result<Self> {
        let config = runfile::Config::read(state)?;
        let upstream = config
            .paperclip_api_url
            .as_deref()
            .and_then(explicit_loopback_origin)
            .ok_or_else(|| invalid_config(Some("paperclip_api_url")))?;
        let (listen, host) = config
            .agent_api_url
            .as_deref()
            .and_then(listen_origin)
            .ok_or_else(|| invalid_config(Some(AGENT_API_URL)))?;
        if listen == upstream {
            return Err(invalid_config(Some(AGENT_API_URL)));
        }

        let client = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(CONNECT_TIMEOUT)
            .timeout(CALL_TIMEOUT)
            .build()
            .map_err(io::Error::other)?;
        Ok(Self {
            state: state.to_path_buf(),
            listen,
            host,
            upstream: format!("http://{upstream}"),
            client,
            issues: IssueLimit::default(),
        })
    }

    pub fn listen(&self) -> SocketAddr {
        self.listen
    }

    pub async fn serve(
        self,
        listener: TcpListener,
        shutdown: impl Future<Output = ()> + Send + 'static,
    ) -> io::Result<()> {
        let proxy = Arc::new(self);
        let router = Router::new().fallback(handle).with_state(proxy.clone());
        let served = axum::serve(listener, router)
            .with_graceful_shutdown(shutdown)
            .await;

        // The stop waits only for open connections, not for a create whose client left, and the
        // process ends before Paperclip answers it. Paperclip may still make the issue, so count it.
        proxy.issues.count_pending();
        served
    }

    /// The run file of this bearer's run while the run is active, or why an issue write cannot
    /// pass. Each cause has its own text, so an agent can tell a finished run from a wrong token.
    /// A run file that swarm cannot read is a fault on this side (503), so a client may try again.
    fn active_run(&self, token: &str) -> Result<ActiveRun, Refusal> {
        let forbidden = |cause| Err(refuse(StatusCode::FORBIDDEN, cause));
        let unreadable = || Err(unavailable(RUN_UNREADABLE));
        let Some((run_id, path)) = jwt_run_id(token).and_then(|run_id| {
            let path = runfile::path(&self.state, &run_id).ok()?;
            Some((run_id, path))
        }) else {
            return forbidden("swarm proxy: bearer is not a run token");
        };

        // A settled file ends the run's writes; one that cannot be read stops them too.
        match runfile::read_settled(&path) {
            Ok(None) => (),
            Ok(Some(_)) => return forbidden(RUN_ENDED),
            Err(_) => return unreadable(),
        }

        match runfile::read_record(&path) {
            Ok(None) => forbidden("swarm proxy: swarm did not start this run"),
            Ok(Some(run)) if run[field::RUN_ID] != run_id.as_str() => unreadable(),
            Ok(Some(run)) if !run[field::SETTLED].is_null() => forbidden(RUN_ENDED),
            Ok(Some(run)) => Ok(ActiveRun {
                path,
                deadline: run[field::DEADLINE].as_u64(),
                issue_id: run[field::ISSUE_ID].as_str().map(str::to_owned),
            }),
            Err(_) => unreadable(),
        }
    }

    /// The run checks of an issue write. A new issue also takes a place in the run's limit.
    fn check_write(&self, route: Route, token: &str) -> Result<Option<Place>, Refusal> {
        if route == Route::Open {
            return Ok(None);
        }

        let run = self.active_run(token)?;
        match route {
            Route::IssueCreate => self.issues.reserve(&run).map(Some),
            Route::Checkout(issue) if run.issue_id.as_deref() != Some(issue) => Err(refuse(
                StatusCode::FORBIDDEN,
                "swarm proxy: checkout is only for the run's own issue",
            )),
            _ => Ok(None),
        }
    }
}

async fn handle(State(proxy): State<Arc<Proxy>>, request: Request) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_owned();
    let response = decide(proxy, request).await;
    eprintln!(
        "flow-proxy: {method} {path} -> {}",
        response.status().as_u16()
    );
    response
}

async fn decide(proxy: Arc<Proxy>, request: Request) -> Response {
    let (parts, body) = request.into_parts();
    let headers = &parts.headers;
    let host_ok = single_header(headers, &header::HOST)
        .is_some_and(|host| host.eq_ignore_ascii_case(&proxy.host))
        && parts
            .uri
            .authority()
            .is_none_or(|authority| authority.as_str().eq_ignore_ascii_case(&proxy.host));
    if !host_ok {
        return refuse(StatusCode::FORBIDDEN, "swarm proxy: host not allowed");
    }

    let Some(token) = single_header(headers, &header::AUTHORIZATION)
        .and_then(|value| value.strip_prefix("Bearer "))
        .filter(|token| !token.is_empty() && !token.contains(' '))
    else {
        let mut response = refuse(StatusCode::UNAUTHORIZED, "swarm proxy: bearer required");
        response
            .headers_mut()
            .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        return response;
    };

    let route = match route(&parts.method, parts.uri.path()) {
        None => return refuse(StatusCode::FORBIDDEN, "swarm proxy: route not allowed"),
        Some(route) => route,
    };
    // The whole body comes before the run checks, so a client that holds back its body holds no
    // place in a run's issue limit.
    let body = match read_body(body).await {
        Ok(body) => body,
        Err(refusal) => return refusal,
    };
    let place = match proxy.check_write(route, token) {
        Ok(place) => place,
        Err(refusal) => return refusal,
    };

    let Some(place) = place else {
        return forward(&proxy, parts, body).await.0;
    };

    // A client that leaves drops this handler, but Paperclip may still make the issue. So the call
    // and its count run in a task that the client cannot stop.
    let create = tokio::spawn(async move {
        let (response, made) = forward(&proxy, parts, body).await;
        if made {
            place.made();
        }
        response
    });

    create.await.unwrap_or_else(|_| {
        refuse(
            StatusCode::INTERNAL_SERVER_ERROR,
            "swarm proxy: issue create failed",
        )
    })
}

/// The answer, and whether Paperclip took the write: it answered 2xx, or it had the request and
/// did not answer within the call limit, so the write may exist.
async fn forward(proxy: &Proxy, parts: Parts, body: Bytes) -> (Response, bool) {
    let mut url = format!("{}{}", proxy.upstream, parts.uri.path());
    if let Some(query) = parts.uri.query() {
        url.push('?');
        url.push_str(query);
    }

    // reqwest sets Host from the upstream URL, so the agent's Host never reaches Paperclip.
    let mut upstream = proxy.client.request(parts.method, url);
    for name in &FORWARD {
        for value in parts.headers.get_all(name) {
            upstream = upstream.header(name, value);
        }
    }

    let mut reply = match upstream.body(body).send().await {
        Ok(reply) => reply,
        Err(error) => {
            let unanswered = error.is_timeout() && !error.is_connect();
            return (upstream_failed(&error), unanswered);
        }
    };
    let made = reply.status().is_success();

    let mut collected = Vec::new();
    loop {
        match reply.chunk().await {
            Ok(Some(chunk)) if collected.len() + chunk.len() <= MAX_BODY => {
                collected.extend_from_slice(&chunk)
            }
            Ok(Some(_)) => {
                let too_large = refuse(StatusCode::BAD_GATEWAY, "swarm proxy: response too large");
                return (too_large, made);
            }
            Ok(None) => break,
            Err(error) => return (upstream_failed(&error), made),
        }
    }

    let mut response = Response::new(Body::from(collected));
    *response.status_mut() = reply.status();
    for (name, value) in reply.headers() {
        if !HOP_BY_HOP.contains(&name.as_str()) && name != header::CONTENT_LENGTH {
            response.headers_mut().append(name, value.clone());
        }
    }
    (response, made)
}

/// The whole request body, up to `MAX_BODY` and within `BODY_TIMEOUT`. Only a body above the
/// limit is 413; a body the client breaks, such as a bad chunk, is 400.
async fn read_body(body: Body) -> Result<Bytes, Response> {
    let Ok(read) = tokio::time::timeout(BODY_TIMEOUT, to_bytes(body, MAX_BODY)).await else {
        return Err(refuse(
            StatusCode::REQUEST_TIMEOUT,
            "swarm proxy: request body timed out",
        ));
    };

    read.map_err(|error| {
        let too_large =
            std::error::Error::source(&error).is_some_and(|source| source.is::<LengthLimitError>());

        if too_large {
            refuse(StatusCode::PAYLOAD_TOO_LARGE, "swarm proxy: body too large")
        } else {
            refuse(
                StatusCode::BAD_REQUEST,
                "swarm proxy: request body unreadable",
            )
        }
    })
}

fn upstream_failed(error: &reqwest::Error) -> Response {
    if error.is_timeout() {
        refuse(
            StatusCode::GATEWAY_TIMEOUT,
            "swarm proxy: Paperclip timed out",
        )
    } else {
        refuse(
            StatusCode::BAD_GATEWAY,
            "swarm proxy: Paperclip unavailable",
        )
    }
}

fn refuse(status: StatusCode, message: &str) -> Response {
    (
        status,
        [(header::CONTENT_TYPE, "application/json")],
        serde_json::json!({ "error": message }).to_string(),
    )
        .into_response()
}

/// A 503 for a swarm file that cannot be read now; the client may try again soon.
fn unavailable(message: &str) -> Response {
    with_retry_after(
        refuse(StatusCode::SERVICE_UNAVAILABLE, message),
        RETRY_UNAVAILABLE_SECS,
    )
}

fn with_retry_after(mut response: Response, secs: u64) -> Response {
    response
        .headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(secs));
    response
}

/// The `run_id` claim of a Paperclip run JWT. The proxy does not check the signature: Paperclip
/// does, and a changed claim fails there, so a forged `run_id` cannot write. A forged create is
/// not counted in the run's limit, because only a create that Paperclip takes is counted; it holds
/// a place only while Paperclip checks it, and counts only when a stop comes in that time
/// (`state/proxy.md`, "New issues").
fn jwt_run_id(token: &str) -> Option<String> {
    let mut parts = token.split('.');
    let (_, payload, _) = (parts.next()?, parts.next()?, parts.next()?);
    if parts.next().is_some() {
        return None;
    }
    let claims: serde_json::Value = serde_json::from_str(&base64_text(payload)?).ok()?;
    // `runfile::path` checks that the claim is a safe file name.
    claims["run_id"].as_str().map(str::to_owned)
}

/// The listen address and the agent's `Host` of `agent_api_url`. The listener binds an IP, so
/// the field must be `http://IP:PORT`, and the agent's Host is exactly this IP and port.
fn listen_origin(url: &str) -> Option<(SocketAddr, String)> {
    let authority =
        http_authority(url).filter(|authority| authority.parse::<SocketAddr>().is_ok())?;
    Some((explicit_loopback_origin(url)?, authority.to_owned()))
}
