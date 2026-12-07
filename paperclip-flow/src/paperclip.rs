use crate::{
    invalid, keychain,
    runfile::{MAX_TREE_TASK_LIMIT, MIN_TREE_TASK_LIMIT},
    time_left,
};
use serde_json::{Value, json};
use std::{
    fmt,
    io::{self, Write},
    net::{IpAddr, Ipv4Addr, SocketAddr, TcpStream},
    time::{Duration, Instant},
};
use wire::{DeadlineReader, read_response};

mod wire;

const TIMEOUT: Duration = Duration::from_secs(10);
const RUN_ID_HEADER: &str = "X-Paperclip-Run-Id";
const ISSUE_ID: &str = "issueId";

const CONTENT_LENGTH: &str = "Content-Length";
const HTTP_PORT: u16 = 80;

pub fn admission_deadline() -> Instant {
    Instant::now() + TIMEOUT
}

pub const BOARD_KEY_ENV: &str = "FLOW_BOARD_KEY";
/// The Keychain item of the key that `swarm serve` reads the board with.
pub const READ_KEY: &str = "swarm-flow-read-key";
pub const LEAD_RESULT_KEY: &str = "flow-lead-result";

#[derive(Debug)]
pub(crate) struct KeychainReadError(io::Error);

impl KeychainReadError {
    pub(crate) fn wrap(error: io::Error) -> io::Error {
        io::Error::new(error.kind(), Self(error))
    }
}

impl fmt::Display for KeychainReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for KeychainReadError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        Some(&self.0)
    }
}

pub mod adapter_env;

pub mod issue {
    pub const STATUS: &str = "status";
    pub const DONE: &str = "done";
    pub const BLOCKED: &str = "blocked";
    pub const TODO: &str = "todo";

    pub const UNBLOCK_DESCRIPTOR: &str = "unblockDescriptor";
    pub const OWNER: &str = "owner";
    pub const AGENT_ID: &str = "agentId";
    pub const ACTION: &str = "action";
    pub const COMMENT_BODY: &str = "body";
}

pub enum DeploymentMode {
    LocalTrusted,
    Authenticated,
}

pub struct Client {
    address: SocketAddr,
    key: Option<String>,
    run_id: Option<String>,
}

pub struct Response {
    pub status: u16,
    pub body: Value,
}

#[derive(Debug)]
pub(crate) struct HttpStatus(pub(crate) u16);

impl fmt::Display for HttpStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Paperclip returned HTTP {}", self.0)
    }
}

impl std::error::Error for HttpStatus {}

impl HttpStatus {
    /// The status of a Paperclip answer outside 2xx that `error` carries.
    pub(crate) fn of(error: &io::Error) -> Option<u16> {
        let cause = error.get_ref()?.downcast_ref::<Self>()?;
        Some(cause.0)
    }
}

#[derive(Debug)]
pub(crate) enum SetupError {
    Origin,
    Mode,
    Credential,
}

impl fmt::Display for SetupError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Origin => "Paperclip URL must be a plain loopback HTTP origin",
            Self::Mode => "Paperclip deployment mode unavailable",
            Self::Credential => "invalid Paperclip credential or run header",
        })
    }
}

impl std::error::Error for SetupError {}

#[derive(Debug)]
struct NonJsonResponse;

impl fmt::Display for NonJsonResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Paperclip success response is not JSON")
    }
}

impl std::error::Error for NonJsonResponse {}

impl Response {
    pub fn require_success(self) -> io::Result<Value> {
        if (200..300).contains(&self.status) {
            Ok(self.body)
        } else {
            Err(io::Error::other(HttpStatus(self.status)))
        }
    }
}

/// Who sends a request: a plain client, or a board session with `Origin` and maybe a cookie.
#[derive(Clone, Copy)]
enum Caller<'a> {
    Plain,
    BoardSession { cookie: Option<&'a str> },
}

impl Client {
    pub fn new(api_url: &str, key: Option<&str>, run_id: Option<&str>) -> io::Result<Self> {
        let address = loopback_origin(api_url)?;

        let key = key.filter(|key| !key.is_empty());
        if key
            .into_iter()
            .chain(run_id)
            .any(|value| !header_value(value))
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                SetupError::Credential,
            ));
        }

        Ok(Self {
            address,
            key: key.map(str::to_owned),
            run_id: run_id.map(str::to_owned),
        })
    }

    pub(crate) fn for_mode(
        api_url: &str,
        service: &str,
        deadline: Instant,
    ) -> io::Result<Option<Self>> {
        let key = match Self::deployment_mode(api_url, deadline)? {
            DeploymentMode::LocalTrusted => None,
            DeploymentMode::Authenticated => {
                let key = keychain::read(service, deadline).map_err(KeychainReadError::wrap)?;
                let Some(key) = key else {
                    return Ok(None);
                };
                Some(key)
            }
        };

        Self::new(api_url, key.as_deref(), None).map(Some)
    }

    pub fn request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
    ) -> io::Result<Response> {
        self.request_until(method, path, body, headers, Instant::now() + TIMEOUT)
    }

    pub(crate) fn request_until(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
        deadline: Instant,
    ) -> io::Result<Response> {
        self.send(method, path, body, headers, Caller::Plain, deadline)
            .map(|(response, _)| response)
    }

    /// A board-session request: it sends `Origin` (Paperclip's board mutation guard wants it) and
    /// the session cookie, and returns the `Set-Cookie` values with the response.
    pub(crate) fn session_request(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        cookie: Option<&str>,
        deadline: Instant,
    ) -> io::Result<(Response, Vec<String>)> {
        self.send(
            method,
            path,
            body,
            &[],
            Caller::BoardSession { cookie },
            deadline,
        )
    }

    fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        headers: &[(&str, &str)],
        caller: Caller,
        deadline: Instant,
    ) -> io::Result<(Response, Vec<String>)> {
        if !method.bytes().all(|byte| byte.is_ascii_uppercase())
            || method.is_empty()
            || !path.starts_with("/api/")
            || path.bytes().any(|byte| !(33..127).contains(&byte))
        {
            return Err(invalid("invalid Paperclip method or path"));
        }

        let body = body.map_or_else(Vec::new, |body| body.to_string().into_bytes());
        let mut request = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nContent-Type: application/json\r\n{CONTENT_LENGTH}: {}\r\n",
            self.address,
            body.len()
        );
        if let Some(key) = &self.key {
            request.push_str(&format!("Authorization: Bearer {key}\r\n"));
        }
        if let Some(run_id) = &self.run_id {
            request.push_str(&format!("{RUN_ID_HEADER}: {run_id}\r\n"));
        }

        for (name, value) in headers {
            if !name.to_ascii_lowercase().starts_with("x-paperclip-")
                || name.eq_ignore_ascii_case(RUN_ID_HEADER)
                || !name
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
                || !header_value(value)
            {
                return Err(invalid("invalid additional Paperclip header"));
            }
            request.push_str(&format!("{name}: {value}\r\n"));
        }

        if let Caller::BoardSession { cookie } = caller {
            request.push_str(&format!("Origin: http://{}\r\n", self.address));
            if let Some(cookie) = cookie {
                if !header_value(cookie) {
                    return Err(invalid("invalid Paperclip session cookie"));
                }
                request.push_str(&format!("Cookie: {cookie}\r\n"));
            }
        }

        request.push_str("\r\n");

        let mut stream = TcpStream::connect_timeout(&self.address, time_left(deadline)?)?;
        for mut part in [request.as_bytes(), body.as_slice()] {
            while !part.is_empty() {
                stream.set_write_timeout(Some(time_left(deadline)?))?;
                let size = stream.write(part)?;
                if size == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                part = &part[size..];
            }
        }
        read_response(DeadlineReader { stream, deadline })
    }

    /// The pinned Paperclip server mounts /api/health in dist/app.js:523.
    /// dist/routes/health.js:326,349 include deploymentMode even without credentials.
    pub fn deployment_mode(api_url: &str, deadline: Instant) -> io::Result<DeploymentMode> {
        let health = Self::new(api_url, None, None)?
            .request_until("GET", "/api/health", None, &[], deadline)
            .map_err(|error| {
                if non_json(&error) {
                    io::Error::new(io::ErrorKind::InvalidData, SetupError::Mode)
                } else {
                    error
                }
            })?
            .require_success()?;

        match health["deploymentMode"].as_str() {
            Some("local_trusted") => Ok(DeploymentMode::LocalTrusted),
            Some("authenticated") => Ok(DeploymentMode::Authenticated),
            _ => Err(io::Error::new(io::ErrorKind::InvalidData, SetupError::Mode)),
        }
    }

    /// Whether an HTTP server answers at a loopback origin before the deadline. Any status
    /// counts, because flow-proxy refuses the routes that it does not pass.
    pub fn answers(api_url: &str, deadline: Instant) -> bool {
        let response = Self::new(api_url, None, None)
            .and_then(|client| client.request_until("GET", "/api/health", None, &[], deadline));
        response.is_ok() || response.is_err_and(|error| non_json(&error))
    }

    pub fn issue_for_run(&self, run_id: &str) -> io::Result<String> {
        self.issue_for_run_until(run_id, Instant::now() + TIMEOUT)
    }

    pub fn issue_for_run_until(&self, run_id: &str, deadline: Instant) -> io::Result<String> {
        let run = self
            .request_until(
                "GET",
                &format!("/api/heartbeat-runs/{}", path_id(run_id)?),
                None,
                &[],
                deadline,
            )?
            .require_success()?;
        let id = run[ISSUE_ID]
            .as_str()
            .or_else(|| run["contextSnapshot"][ISSUE_ID].as_str());
        path_id(id.ok_or_else(|| invalid("Paperclip run has no issue ID"))?).map(str::to_owned)
    }

    pub fn read_issue_until(&self, issue_id: &str, deadline: Instant) -> io::Result<Value> {
        let issue = self
            .request_until(
                "GET",
                &format!("/api/issues/{}", path_id(issue_id)?),
                None,
                &[],
                deadline,
            )?
            .require_success()?;
        if issue["id"] != issue_id {
            return Err(invalid("Paperclip issue ID did not match"));
        }
        Ok(issue)
    }

    pub fn list_children_until(
        &self,
        company_id: &str,
        parent_id: &str,
        limit: u64,
        deadline: Instant,
    ) -> io::Result<Vec<Value>> {
        let company_id = path_id(company_id)?;
        let parent_id = path_id(parent_id)?;
        if !(MIN_TREE_TASK_LIMIT..=MAX_TREE_TASK_LIMIT).contains(&limit) {
            return Err(invalid("invalid Paperclip child list limit"));
        }

        let path = children_path(company_id, parent_id, limit);

        let Value::Array(mut children) = self
            .request_until("GET", &path, None, &[], deadline)?
            .require_success()?
        else {
            return Err(invalid("invalid Paperclip child list"));
        };

        children.truncate(limit as usize);
        for child in &children {
            child_id(child, parent_id)?;
        }
        Ok(children)
    }

    pub fn set_status(&self, issue_id: &str, status: &str) -> io::Result<()> {
        self.patch_issue(issue_id, &json!({(issue::STATUS): status}))
    }

    pub fn block(&self, issue_id: &str, agent_id: &str, cause: &str) -> io::Result<()> {
        // The run credential can name only its own agent as the unblock owner.
        self.patch_issue(
            issue_id,
            &json!({
                (issue::STATUS): issue::BLOCKED,
                (issue::UNBLOCK_DESCRIPTOR): {
                    (issue::OWNER): { (issue::AGENT_ID): path_id(agent_id)? },
                    (issue::ACTION): format!("{cause}. The board owner must review and free this issue"),
                },
            }),
        )
    }

    fn patch_issue(&self, issue_id: &str, body: &Value) -> io::Result<()> {
        self.request(
            "PATCH",
            &format!("/api/issues/{}", path_id(issue_id)?),
            Some(body),
            &[],
        )?
        .require_success()
        .map(|_| ())
    }

    pub fn comment(&self, issue_id: &str, body: &str) -> io::Result<()> {
        self.request(
            "POST",
            &format!("/api/issues/{}/comments", path_id(issue_id)?),
            Some(&json!({(issue::COMMENT_BODY): body})),
            &[],
        )?
        .require_success()
        .map(|_| ())
    }

    pub fn free(&self, issue_id: &str, _agent_id: &str) -> io::Result<()> {
        self.set_status(issue_id, issue::TODO)
    }
}

pub(crate) fn children_path(company_id: &str, parent_id: &str, limit: u64) -> String {
    format!(
        "/api/companies/{company_id}/issues?parentId={parent_id}&sortField=created&sortDir=asc&limit={limit}"
    )
}

pub fn parent_id(issue: &Value) -> io::Result<Option<&str>> {
    match issue.get("parentId") {
        Some(Value::Null) => Ok(None),
        Some(Value::String(id)) => path_id(id).map(Some),
        _ => Err(invalid("invalid Paperclip parentId")),
    }
}

pub(crate) fn child_id<'a>(issue: &'a Value, parent: &str) -> io::Result<&'a str> {
    if parent_id(issue).ok().flatten() != Some(parent) {
        return Err(invalid("invalid Paperclip child list"));
    }
    path_id(issue["id"].as_str().unwrap_or_default())
}

/// The server answered, with a body that is not JSON.
fn non_json(error: &io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|cause| cause.is::<NonJsonResponse>())
}

/// The address of a plain loopback `http` origin, such as `http://127.0.0.1:3100`.
pub fn loopback_origin(api_url: &str) -> io::Result<SocketAddr> {
    http_authority(api_url)
        .and_then(loopback_address)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, SetupError::Origin))
}

pub fn path_id(id: &str) -> io::Result<&str> {
    if !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_'))
    {
        Ok(id)
    } else {
        Err(invalid("invalid Paperclip ID"))
    }
}

/// `loopback_origin` with an explicit, non-zero port: `http://IP:PORT` or `http://localhost:PORT`.
/// flow-proxy needs it, because it must not take port 80 for a missing port.
pub(crate) fn explicit_loopback_origin(url: &str) -> Option<SocketAddr> {
    let authority = http_authority(url)?;
    let explicit_port =
        authority.parse::<SocketAddr>().is_ok() || authority.starts_with("localhost:");
    loopback_address(authority).filter(|address| explicit_port && address.port() != 0)
}

/// flow-proxy's listen address and the agent's `Host` of `agent_api_url`. The listener binds an
/// IP, so the field must be `http://IP:PORT`, and the agent's Host is exactly this IP and port.
/// The setup panel's writer checks the field with this rule too.
pub(crate) fn listen_origin(url: &str) -> Option<(SocketAddr, String)> {
    let authority =
        http_authority(url).filter(|authority| authority.parse::<SocketAddr>().is_ok())?;
    Some((explicit_loopback_origin(url)?, authority.to_owned()))
}

/// The authority of a plain `http://` origin, with no trailing `/`.
pub(crate) fn http_authority(url: &str) -> Option<&str> {
    let authority = url.strip_prefix("http://")?;
    Some(authority.strip_suffix('/').unwrap_or(authority))
}

fn loopback_address(authority: &str) -> Option<SocketAddr> {
    if let Ok(address) = authority.parse::<SocketAddr>() {
        return address.ip().is_loopback().then_some(address);
    }
    if let Ok(address) = authority
        .trim_start_matches('[')
        .trim_end_matches(']')
        .parse::<IpAddr>()
    {
        return address
            .is_loopback()
            .then(|| SocketAddr::new(address, HTTP_PORT));
    }

    let port = if authority == "localhost" {
        HTTP_PORT
    } else {
        authority.strip_prefix("localhost:")?.parse().ok()?
    };
    Some(SocketAddr::from((Ipv4Addr::LOCALHOST, port)))
}

fn header_value(value: &str) -> bool {
    value.bytes().all(|byte| (32..127).contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn client_requires_loopback_api_origin() {
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
        listener.set_nonblocking(true).unwrap();
        let local = listener.local_addr().unwrap();
        let remote = format!("http://203.0.113.5:{}", local.port());

        let Err(error) = Client::new(&remote, None, None) else {
            panic!("accepted a non-loopback API origin");
        };
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
        assert!(Client::new(&format!("http://{local}"), None, None).is_ok());
        assert_eq!(
            listener.accept().unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
    }
}
