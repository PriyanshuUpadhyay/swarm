//! `swarm pty <verb>`, the client half that the tmux-swarm adapter runs for a `pty:` pane.

mod bounded;

use super::acp::{AcpSpawnConfig, AcpWireStatus};
use super::{REQUEST_TIMEOUT, Request, SPAWN_ACP_TIMEOUT, TerminalSize, socket_dir, socket_of};
use std::collections::HashMap;
use std::io::{BufRead, Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};
use swarm::agent_state::AgentState;
use swarm::screen::Prompt;

/// One request to the host behind `socket`, and its `out`.
fn request(
    socket: &std::path::Path,
    request: Request,
) -> Result<String, Box<dyn std::error::Error>> {
    request_within(socket, request, REQUEST_TIMEOUT)
}

fn request_within(
    socket: &std::path::Path,
    request: Request,
    timeout: Duration,
) -> Result<String, Box<dyn std::error::Error>> {
    let stream = UnixStream::connect(socket)
        .map_err(|error| format!("swarm pty: no host at {}: {error}", socket.display()))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout.min(REQUEST_TIMEOUT)))?;
    exchange(stream, request)
}

fn exchange(
    mut stream: impl Read + Write,
    request: Request,
) -> Result<String, Box<dyn std::error::Error>> {
    let listing = matches!(request, Request::List);
    write_request(&mut stream, request)?;
    let mut line = String::new();
    std::io::BufReader::new(stream).read_line(&mut line)?;

    let reply: serde_json::Value = serde_json::from_str(&line)?;
    match reply["ok"].as_bool() {
        Some(true) if listing && !reply["out"].is_string() => {
            Err("swarm pty: bad list reply".into())
        }
        Some(true) => Ok(reply["out"].as_str().unwrap_or_default().to_string()),
        _ => Err(reply["error"]
            .as_str()
            .unwrap_or("swarm pty: bad reply")
            .into()),
    }
}

fn write_request(mut stream: impl Write, request: Request) -> crate::CliResult {
    writeln!(stream, "{}", serde_json::to_string(&request)?)?;
    Ok(())
}

/// The session and child number of a `pty:<session>:<n>` pane.
fn pane_of(pane: &str) -> Result<(&str, u64), Box<dyn std::error::Error>> {
    let bad = || format!("swarm pty: bad pane {pane:?}");
    let (session, n) = pane
        .strip_prefix("pty:")
        .and_then(|rest| rest.rsplit_once(':'))
        .ok_or_else(bad)?;
    crate::cli::valid_session_id(session)?;
    Ok((session, n.parse().map_err(|_| bad())?))
}

/// Direct reads have no subprocess watchdog. Share one deadline from lookup through the reply.
fn read_pane(
    pane: &str,
    timeout: Duration,
    request: impl FnOnce(u64) -> Request,
) -> Option<String> {
    if timeout.is_zero() {
        return None;
    }

    let deadline = Instant::now().checked_add(timeout)?;
    let (session, n) = pane_of(pane).ok()?;
    let socket = socket_of(session).ok()?;
    let stream = bounded::Stream::connect(&socket, deadline).ok()?;
    let out = exchange(stream, request(n)).ok()?;
    (Instant::now() < deadline).then_some(out)
}

/// The structured state and open prompt of an ACP-backed `pty:` pane, or None for a PTY pane or
/// non-`pty:` pane.
pub(crate) fn acp_status(pane: &str) -> Option<(AgentState, Option<Prompt>)> {
    acp_status_within(pane, Duration::from_millis(500))
}

/// Like `acp_status`, bounded by the caller's remaining timeout.
pub(crate) fn acp_status_within(
    pane: &str,
    timeout: Duration,
) -> Option<(AgentState, Option<Prompt>)> {
    let raw = read_pane(pane, timeout, |n| Request::Status { n })?;
    if raw.trim().is_empty() {
        return None;
    }
    serde_json::from_str::<AcpWireStatus>(&raw)
        .ok()?
        .into_parts()
}

/// Reads the visible screen of a hosted `pty:` pane directly over its host socket, avoiding a
/// `sh` + `swarm pty screen` subprocess on every poll.
pub(crate) fn pty_screen(pane: &str, timeout: Duration) -> Option<String> {
    read_pane(pane, timeout, |n| Request::Screen { n })
}

/// Reads the scrollback and visible screen of a hosted `pty:` pane directly over its host socket.
pub(crate) fn pty_capture(pane: &str, timeout: Duration) -> Option<String> {
    read_pane(pane, timeout, |n| Request::Capture { n })
}

/// True when an already-running `swarm pty host` daemon from before ADR 0184 rejected a newer
/// request variant (`status`, `ring`, `interrupt`, `answer`, `spawnacp`).
fn is_legacy_host_error(error: &(dyn std::error::Error + 'static)) -> bool {
    error.to_string().contains("unknown variant")
}

/// Whether the running `swarm pty host` at `socket` understands ADR 0184 ACP requests.
/// A new host answers `Status { n: 0 }` with `ok` or `swarm pty: no pane ...`; an older host
/// returns `unknown variant \`status\``, and an unreachable host fails safe to `false`.
pub(crate) fn host_supports_acp(socket: &std::path::Path) -> bool {
    match request_within(socket, Request::Status { n: 0 }, Duration::from_millis(500)) {
        Ok(_) => true,
        Err(error) => error.to_string().contains("no pane"),
    }
}

/// Answer an ACP-backed `pty:` pane's open question or permission directly over JSON-RPC.
/// Returns `Ok(true)` when handled by ACP, `Ok(false)` when `pane` is not an ACP pane or runs
/// on a pre-ACP `swarm pty host` daemon.
pub(crate) fn acp_answer(
    pane: &str,
    prompt_id: &str,
    choice: Option<usize>,
    text: Option<&str>,
) -> Result<bool, Box<dyn std::error::Error>> {
    let Ok((session, n)) = pane_of(pane) else {
        return Ok(false);
    };
    let socket = socket_of(session)?;
    match request(
        &socket,
        Request::Answer {
            n,
            prompt_id: prompt_id.to_owned(),
            choice,
            text: text.map(str::to_owned),
        },
    ) {
        Ok(out) => Ok(out == "acp"),
        Err(error) if is_legacy_host_error(&*error) => Ok(false),
        Err(error) => Err(error),
    }
}

/// `swarm pty <verb>`: one tmux-swarm verb for a `pty:` pane. It reads the `SWARM_*` vars that
/// the adapter runtime exports.
pub(crate) fn client(verb: &str) -> Result<String, Box<dyn std::error::Error>> {
    let var = |name: &str| std::env::var(format!("SWARM_{name}")).unwrap_or_default();
    if verb == "spawn" {
        let acp_config = var("ACP_CONFIG");
        if !acp_config.is_empty() {
            let text = std::fs::read_to_string(&acp_config)?;
            let config: AcpSpawnConfig = serde_json::from_str(&text)?;
            return request_within(
                std::path::Path::new(&var("PTY_HOST")),
                Request::SpawnAcp {
                    config: Box::new(config),
                },
                SPAWN_ACP_TIMEOUT,
            );
        }
        let mut env: HashMap<String, String> = ["SESSION_ID", "AGENT_ID", "HOME", "ADAPTER"]
            .iter()
            .map(|name| (format!("SWARM_{name}"), var(name)))
            .collect();
        // A hosted chair spawns its children on the same host (ADR 0131).
        if var("AGENT_ID") == "orchestrator" {
            env.insert("SWARM_PTY_HOST".into(), var("PTY_HOST"));
        }
        let cwd = std::env::current_dir()?.to_string_lossy().into_owned();
        let feed = var("FEED");
        return request(
            std::path::Path::new(&var("PTY_HOST")),
            Request::Spawn { cwd, env, feed },
        );
    }
    if verb == "list" {
        let target = var("LIST_PANE");
        if !target.is_empty() {
            let (session, _) = pane_of(&target)?;
            let socket = socket_of(session)?;
            // A stopped host removes its socket. An existing host must answer for itself.
            if !socket.try_exists()? {
                return Ok(String::new());
            }
            return request(&socket, Request::List);
        }

        // Every live host of this user, as tmux lists every pane on its server.
        let mut out = String::new();
        for entry in std::fs::read_dir(socket_dir()?)?.flatten() {
            if let Ok(text) = request(&entry.path(), Request::List) {
                out.push_str(&text);
            }
        }
        return Ok(out);
    }
    let pane = var("PANE");
    let (session, n) = pane_of(&pane)?;
    let socket = socket_of(session)?;
    let send = |op| request(&socket, op);
    let key = |key| send(Request::Key { n, key });
    match verb {
        "ring" => {
            let text = var("TEXT");
            let guarded = var("FLOW_FOLLOWUP") == "1";
            let ring = if guarded {
                Request::FlowRing { n, text }
            } else {
                Request::Ring { n, text }
            };
            match send(ring) {
                Ok(mode) if mode == "acp" => return Ok(String::new()),
                Ok(_) => {}
                Err(error) if !guarded && is_legacy_host_error(&*error) => {
                    send(Request::Write {
                        n,
                        text: var("TEXT"),
                    })?;
                }
                Err(error) => return Err(error),
            }
            // A CLI that reads a fast Enter as part of a paste keeps it.
            std::thread::sleep(std::time::Duration::from_millis(500));
            key("Enter".into())
        }
        "interrupt" => match send(Request::Interrupt { n }) {
            Ok(out) => Ok(out),
            Err(error) if is_legacy_host_error(&*error) => key("Escape".into()),
            Err(error) => Err(error),
        },
        "key" => key(var("KEY")),
        "screen" => send(Request::Screen { n }),
        "capture" => send(Request::Capture { n }),
        "close" => send(Request::Close { n }),
        "attach" => attach(&socket, n).map(|()| String::new()),
        _ => Err(format!("swarm pty: unknown verb {verb}").into()),
    }
}

/// Set by SIGWINCH, so the viewer sends its new size.
static RESIZED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

extern "C" fn note_resize(_: libc::c_int) {
    RESIZED.store(true, std::sync::atomic::Ordering::Relaxed);
}

/// This terminal's rows and columns, as `{"rows", "cols"}`, or none on a non-terminal.
fn terminal_size() -> TerminalSize {
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };
    // SAFETY: TIOCGWINSZ writes a local winsize.
    if unsafe { libc::ioctl(0, libc::TIOCGWINSZ, &mut size) } != 0
        || size.ws_row == 0
        || size.ws_col == 0
    {
        return TerminalSize::default();
    }
    TerminalSize {
        rows: Some(size.ws_row.into()),
        cols: Some(size.ws_col.into()),
    }
}

/// `swarm pty attach`: shows a hosted pane on this terminal and sends it the keys typed here,
/// until the pane ends or this terminal goes (ADR 0131).
fn attach(socket: &std::path::Path, n: u64) -> Result<(), Box<dyn std::error::Error>> {
    let stream = UnixStream::connect(socket)
        .map_err(|error| format!("swarm pty: no host at {}: {error}", socket.display()))?;
    // Before the size is read, so a resize during the reply still reaches the pane.
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        let mut action: libc::sigaction = std::mem::zeroed();
        action.sa_sigaction = note_resize as extern "C" fn(libc::c_int) as usize;
        action.sa_flags = libc::SA_RESTART;
        libc::sigaction(libc::SIGWINCH, &action, std::ptr::null_mut());
    }
    let size = terminal_size();
    // Only the reply is bounded; the viewer then waits on the pane for as long as it shows.
    stream.set_read_timeout(Some(REQUEST_TIMEOUT))?;
    stream.set_write_timeout(Some(REQUEST_TIMEOUT))?;
    write_request(&stream, Request::Attach { n, size })?;
    let mut reader = std::io::BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    stream.set_read_timeout(None)?;
    stream.set_write_timeout(None)?;
    let mut keys = stream.try_clone()?;
    let reply: serde_json::Value = serde_json::from_str(&line)?;
    if reply["ok"] != true {
        return Err(reply["error"]
            .as_str()
            .unwrap_or("swarm pty: bad reply")
            .into());
    }
    let _raw = crate::cli::raw_terminal();
    let socket = socket.to_path_buf();
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if RESIZED.swap(false, std::sync::atomic::Ordering::Relaxed) {
                let _ = request(
                    &socket,
                    Request::Resize {
                        n,
                        size: terminal_size(),
                    },
                );
            }
        }
    });
    std::thread::spawn(move || {
        let _ = std::io::copy(&mut std::io::stdin().lock(), &mut keys);
        let _ = keys.shutdown(std::net::Shutdown::Write);
    });
    let mut stdout = std::io::stdout().lock();
    let mut chunk = [0; 65536];
    loop {
        match reader.read(&mut chunk) {
            Ok(0) => break,
            Ok(read) => {
                if stdout
                    .write_all(&chunk[..read])
                    .and_then(|()| stdout.flush())
                    .is_err()
                {
                    break;
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(_) => break,
        }
    }
    // The pane's CLI may have left the main screen, mouse reports, bracketed paste, or a hidden
    // cursor on; turn them off, as tmux does when a client detaches.
    let _ = stdout
        .write_all(b"\x1b[?1049l\x1b[?1000l\x1b[?1002l\x1b[?1003l\x1b[?1006l\x1b[?2004l\x1b[?25h")
        .and_then(|()| stdout.flush());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_a_pane_id() {
        let session = uuid::Uuid::now_v7().to_string();
        let pane = format!("pty:{session}:12");
        assert_eq!(pane_of(&pane).unwrap(), (session.as_str(), 12));
        assert!(pane_of("pty:../x:1").is_err());
        assert!(pane_of("%3").is_err());
    }

    #[test]
    fn typed_text_to_working_acp_respects_unified_questions_and_stored_blocks() {
        use crate::cli::test_support::{CODER, ring_session};
        use swarm::question::{add_request, answer_single_text, parse_questions_args};

        let (root, connection, session) = ring_session(
            "type-acp",
            Some("agy"),
            "ring = echo \"$SWARM_TEXT\" >> '{screen}.log'\n\
             capture = echo capture >> '{screen}.log'; cat '{screen}'",
            "────\n> \n────\n? for shortcuts\n",
        );
        let adapter = swarm::adapter::load(&root, "fake").unwrap();
        let pane = format!("pty:{session}:2");
        // The question reader opens its own connection to check the current pane.
        let db = root.join("swarm.db");
        connection
            .execute("VACUUM INTO ?1", [db.to_str().unwrap()])
            .unwrap();
        let connection = swarm::store::open(&db).unwrap();
        swarm::store::set_pane(&connection, &session, CODER, &pane).unwrap();
        let send = |text| {
            crate::cli::type_text(&connection, &adapter, &root, &session, CODER, &pane, text)
        };
        let questions = parse_questions_args(&serde_json::json!({
            "questions": [{"question": "Which file?"}]
        }))
        .unwrap();
        let request = add_request(
            &connection,
            &root,
            &session,
            CODER,
            Some(pane.clone()),
            questions,
        )
        .unwrap();

        // The host reports only native ACP dialogs. The MCP request is already live on disk.
        let sock = socket_of(&session).unwrap();
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut line = String::new();
                std::io::BufReader::new(&stream)
                    .read_line(&mut line)
                    .unwrap();
                if line.is_empty() {
                    continue;
                }
                if line == "stop\n" {
                    break;
                }
                let reply = r#"{"ok":true,"out":"{\"state\":\"working\"}"}"#;
                writeln!(stream, "{reply}").unwrap();
            }
        });
        let pending = send("pending");
        answer_single_text(&connection, &root, &session, CODER, &request.id, "main.rs").unwrap();
        let ready = send("ready");
        swarm::store::set_state(
            &connection,
            &session,
            CODER,
            &AgentState::waiting(None),
            swarm::agent_state::Source::Host,
            1,
        )
        .unwrap();
        let blocked = send("blocked");
        writeln!(UnixStream::connect(&sock).unwrap(), "stop").unwrap();
        server.join().unwrap();
        std::fs::remove_file(sock).unwrap();
        let log = std::fs::read_to_string(root.join("screen.log")).unwrap();
        std::fs::remove_dir_all(root).unwrap();
        let refusal = pending.unwrap_err().to_string();
        assert!(refusal.contains("shows a question"), "{refusal}");
        ready.unwrap();
        assert!(blocked.is_err());
        assert_eq!(log, "ready\n");
    }

    #[test]
    fn detects_pre_acp_host_by_unknown_variant_reply() {
        let sock = std::path::PathBuf::from(format!("/tmp/swarm-leg-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        let server = std::thread::spawn(move || {
            for (idx, stream) in listener.incoming().take(3).enumerate() {
                let mut stream = stream.unwrap();
                let mut line = String::new();
                std::io::BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                let reply = match idx {
                    0 => {
                        r#"{"ok":false,"error":"unknown variant `status`, expected one of `spawn`, `list`, `write`"}"#
                    }
                    1 => r#"{"ok":false,"error":"swarm pty: no pane pty:s:0"}"#,
                    _ => r#"{"ok":true,"out":""}"#,
                };
                writeln!(stream, "{reply}").unwrap();
            }
        });
        assert!(!host_supports_acp(&sock));
        assert!(host_supports_acp(&sock));
        assert!(request(&sock, Request::List).is_ok());
        server.join().unwrap();
        let _ = std::fs::remove_file(&sock);
    }
}
