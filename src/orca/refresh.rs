//! Orca's usage refresh (ADR 0191). Orca's CLI has no refresh, so swarm asks Orca's local runtime
//! socket for the account list with `refreshProvider`, as Orca's own app does. The socket, its token
//! and the request shape are Orca's own, not a published interface, so an Orca update can break
//! this; the plain read (`snapshot`) stays on the CLI.

use super::*;
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixStream;

/// Orca's runtime file in its data folder: the socket path, the token and the runtime id.
const RUNTIME_FILE: &str = "orca-runtime.json";
/// An account list is tens of kilobytes; more than this is not one.
const MAX_REPLY_BYTES: u64 = 16 * 1024 * 1024;

/// Orca's name for a provider in `refreshProvider`.
fn refresh_name(provider: Provider) -> Option<&'static str> {
    match provider {
        Provider::Claude => Some("claude"),
        Provider::Codex => Some("codex"),
        Provider::Agy => Some("antigravity"),
        Provider::Pi => None,
    }
}

/// Asks Orca to read `provider`'s usage again, and returns Orca's account list after that read.
/// For Claude and Codex Orca reads every account it manages, though its reply waits only so long
/// for the idle Claude ones; for AGY it waits for the active account alone.
pub fn refresh(provider: Provider, deadline: Instant) -> Result<Snapshot, String> {
    let name = refresh_name(provider).ok_or("Orca keeps no usage for this provider")?;
    call(
        &user_data(),
        json!({"refreshUsage": false, "refreshProvider": name}),
        deadline,
    )
}

/// Orca's account list as it is now, with no read: the one to take after refreshes finish.
pub fn current(deadline: Instant) -> Result<Snapshot, String> {
    call(&user_data(), json!({"refreshUsage": false}), deadline)
}

/// Orca's runtime file. Orca writes it for its user only; one that others can change could name
/// their socket.
fn runtime(user_data: &Path) -> Result<Value, String> {
    let path = user_data.join(RUNTIME_FILE);
    let mode = std::fs::metadata(&path)
        .map_err(|_| "Orca is not running; it has no runtime file")?
        .permissions()
        .mode();
    if mode & 0o022 != 0 {
        return Err("Orca's runtime file is writable by other users".into());
    }

    std::fs::read(&path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .ok_or_else(|| "Orca's runtime file is not JSON".into())
}

/// One `accounts.list` call on Orca's socket: a JSON line with the token, then lines until the
/// reply with this request's id. Orca sends `_keepalive` lines while it works.
fn call(user_data: &Path, params: Value, deadline: Instant) -> Result<Snapshot, String> {
    let runtime = runtime(user_data)?;
    let endpoint = runtime["transports"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|transport| transport["kind"] == "unix")
        .and_then(|transport| transport["endpoint"].as_str())
        .ok_or("Orca's runtime has no local socket")?;
    let token = text(&runtime["authToken"]).ok_or("Orca's runtime has no token")?;

    let stream = UnixStream::connect(endpoint).map_err(|_| "Orca did not answer on its socket")?;
    let left = || {
        deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| "Orca did not finish the usage refresh in time".to_string())
    };

    stream.set_write_timeout(Some(left()?)).ok();
    let id = uuid::Uuid::now_v7().to_string();
    let request =
        json!({"id": id, "authToken": token, "method": "accounts.list", "params": params});
    (&stream)
        .write_all(format!("{request}\n").as_bytes())
        .map_err(|_| "Orca did not take the usage refresh")?;

    let mut reply = BufReader::new((&stream).take(MAX_REPLY_BYTES));
    loop {
        stream.set_read_timeout(Some(left()?)).ok();
        let mut line = String::new();
        let read = reply
            .read_line(&mut line)
            .map_err(|_| "Orca did not finish the usage refresh in time")?;
        if read == 0 {
            return Err("Orca closed its socket before it answered".into());
        }

        if line.trim().is_empty() {
            continue;
        }
        let frame: Value =
            serde_json::from_str(line.trim()).map_err(|_| "Orca's reply is not JSON")?;
        if frame.get("_keepalive").is_none() {
            return answer(&frame, &id, &runtime["runtimeId"]);
        }
    }
}

/// The account list in Orca's reply `frame` to request `id`, or why it is not one.
fn answer(frame: &Value, id: &str, runtime_id: &Value) -> Result<Snapshot, String> {
    if frame["id"].as_str() != Some(id) {
        return Err("Orca's reply is for another request".into());
    }
    if frame["_meta"]["runtimeId"]
        .as_str()
        .is_some_and(|served| Some(served) != runtime_id.as_str())
    {
        return Err("Orca restarted during the usage refresh".into());
    }

    if frame["ok"] != true || !frame["result"].is_object() {
        let error = text(&frame["error"]["message"]).unwrap_or_else(|| "no reason".into());
        return Err(format!("Orca refused the usage refresh: {error}"));
    }
    Ok(Snapshot(json!({"ok": true, "result": frame["result"]})))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profiles::native::deadline;
    use std::os::unix::net::UnixListener;

    /// A stand-in Orca in a new folder: its runtime file, and a socket that answers one request
    /// with `answer(request)`, after a keepalive line.
    fn orca(name: &str, answer: fn(&Value) -> Value) -> (PathBuf, std::thread::JoinHandle<Value>) {
        let dir = crate::paths::scratch(&format!("orca-{name}")).unwrap();
        let socket = dir.join("o.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let runtime = json!({"authToken": "t0ken", "runtimeId": "r1",
            "transports": [{"kind": "websocket", "endpoint": "ws://x"}, {"kind": "unix", "endpoint": socket}]});
        std::fs::write(dir.join(RUNTIME_FILE), runtime.to_string()).unwrap();
        std::fs::set_permissions(
            dir.join(RUNTIME_FILE),
            std::fs::Permissions::from_mode(0o600),
        )
        .unwrap();

        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut line = String::new();
            BufReader::new(&stream).read_line(&mut line).unwrap();
            let request: Value = serde_json::from_str(&line).unwrap();
            let reply = answer(&request);
            (&stream)
                .write_all(format!("{{\"_keepalive\":true}}\n{reply}\n").as_bytes())
                .unwrap();
            request
        });
        (dir, server)
    }

    #[test]
    fn a_refresh_sends_the_token_and_provider_and_takes_the_reply_after_a_keepalive() {
        let (dir, server) = orca("ok", |request| {
            json!({"id": request["id"], "ok": true, "_meta": {"runtimeId": "r1"},
                "result": {"claude": {"accounts": []}, "rateLimits": {}}})
        });

        let snapshot = call(
            &dir,
            json!({"refreshUsage": false, "refreshProvider": "claude"}),
            deadline(10),
        )
        .unwrap();
        let request = server.join().unwrap();
        assert_eq!(
            (&request["method"], &request["authToken"]),
            (&json!("accounts.list"), &json!("t0ken"))
        );
        assert_eq!(request["params"]["refreshProvider"], "claude");
        assert!(snapshot.rate_limits().is_object());
    }

    #[test]
    fn a_refused_refresh_or_a_reply_from_a_restarted_orca_is_an_error() {
        let (dir, server) = orca(
            "no",
            |request| json!({"id": request["id"], "ok": false, "error": {"message": "not allowed"}}),
        );
        let error = call(&dir, json!({}), deadline(10)).unwrap_err();
        assert_eq!(error, "Orca refused the usage refresh: not allowed");
        server.join().unwrap();

        let (dir, server) = orca(
            "r2",
            |request| json!({"id": request["id"], "ok": true, "_meta": {"runtimeId": "r2"}, "result": {}}),
        );
        let error = call(&dir, json!({}), deadline(10)).unwrap_err();
        assert_eq!(error, "Orca restarted during the usage refresh");
        server.join().unwrap();
    }
}
