//! Socket request reader and dispatcher for `swarm pty host`.

use super::pane::spawn;
use super::screen::{capture, key_bytes, screen};
use super::{
    Child, Children, ENDS_STALE, MAX_REQUEST, REQUEST_TIMEOUT, Request, acp, attach, hang_up, lock,
};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicU64, Ordering};

pub(super) fn serve(stream: UnixStream, children: &Children, next: &AtomicU64, session: &str) {
    let _ = stream.set_write_timeout(Some(REQUEST_TIMEOUT));
    let request = read_request(&stream)
        .map_err(|error| error.to_string())
        .and_then(|line| serde_json::from_str::<Request>(&line).map_err(|error| error.to_string()));
    // A viewer keeps its connection, and the first line of its stream is the reply.
    let spawning_acp = matches!(&request, Ok(Request::SpawnAcp { .. }));
    let reply = match request {
        Ok(Request::Attach { n, size }) => {
            let attached = stream
                .try_clone()
                .map_err(|error| error.to_string())
                .and_then(|viewer| attach::attach(viewer, n, size, children));
            match attached {
                Ok(()) => return,
                Err(error) => Err(error),
            }
        }
        other => other.and_then(|request| handle(request, children, next, session)),
    };
    let reply = match reply {
        Ok(out) => serde_json::json!({"ok": true, "out": out}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    };
    // A client that timed out before learning the pane ID cannot clean up this child.
    if writeln!(&stream, "{reply}").is_err()
        && spawning_acp
        && let Some(n) = reply["out"]
            .as_str()
            .and_then(|pane| pane.rsplit_once(':'))
            .and_then(|(_, n)| n.parse().ok())
    {
        let _ = handle(Request::Close { n }, children, next, session);
    }
}

/// One request line, read under one deadline for the whole line, so a client that sends a byte at a
/// time holds no thread for longer.
fn read_request(mut stream: &UnixStream) -> std::io::Result<String> {
    let deadline = std::time::Instant::now() + REQUEST_TIMEOUT;
    let mut line = Vec::new();
    let mut chunk = [0; 4096];
    while !line.contains(&b'\n') {
        let left = deadline
            .checked_duration_since(std::time::Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or(std::io::ErrorKind::TimedOut)?;
        stream.set_read_timeout(Some(left))?;
        let read = stream.read(&mut chunk)?;
        if read == 0 {
            break;
        }
        line.extend_from_slice(&chunk[..read]);
        if line.len() as u64 > MAX_REQUEST {
            return Err(std::io::Error::other("swarm pty: request too long"));
        }
    }
    String::from_utf8(line).map_err(std::io::Error::other)
}

fn handle(
    request: Request,
    children: &Children,
    next: &AtomicU64,
    session: &str,
) -> Result<String, String> {
    use Request::*;
    let n = match &request {
        Spawn { cwd, env, feed } => {
            let n = next.fetch_add(1, Ordering::Relaxed);
            let pane = format!("pty:{session}:{n}");
            spawn(&pane, cwd, env, feed, children.clone(), n)
                .map_err(|error| format!("swarm pty: spawn: {error}"))?;
            return Ok(pane);
        }
        SpawnAcp { config } => {
            let n = next.fetch_add(1, Ordering::Relaxed);
            let pane = format!("pty:{session}:{n}");
            acp::spawn(&pane, (**config).clone(), children.clone(), n)
                .map_err(|error| format!("swarm pty: spawn-acp: {error}"))?;
            return Ok(pane);
        }

        List => {
            let now = crate::cli::unix_now().map_or(0, |now| now as u64);
            return Ok(lock(children)
                .iter()
                .map(|(n, child)| {
                    let active = child.activity().load(Ordering::Relaxed).min(now);
                    let chair = match child {
                        Child::Pty(pty) if pty.chair && pty.foreground_job().is_some() => {
                            " chair=pty"
                        }
                        Child::Acp(acp) if acp.ready_chair(session) => " chair=idle-acp",
                        Child::Pty(_) | Child::Acp(_) => "",
                    };
                    // The chair marker stays the last word.
                    format!("pty:{session}:{n} - activity={active} {ENDS_STALE}{chair}\n")
                })
                .collect());
        }

        Ring { n, .. }
        | FlowRing { n, .. }
        | Interrupt { n }
        | Status { n }
        | Answer { n, .. }
        | Write { n, .. }
        | Key { n, .. }
        | Screen { n }
        | Capture { n }
        | Resize { n, .. }
        | Close { n } => *n,
        Attach { .. } => return Err("swarm pty: attach requires a viewer connection".into()),
    };
    let mut children = lock(children);
    let missing = || format!("swarm pty: no pane pty:{session}:{n}");
    if matches!(request, Close { .. }) {
        match children.remove(&n).ok_or_else(missing)? {
            Child::Pty(hosted) => hang_up(&hosted),
            Child::Acp(acp) => acp.close(),
        }
        return Ok(String::new());
    }
    let child = children.get(&n).ok_or_else(missing)?;
    match child {
        Child::Acp(acp) => match request {
            FlowRing { text, .. } => {
                acp.submit(&text, Some(session))?;
                Ok("acp".into())
            }
            Ring { text, .. } | Write { text, .. } => {
                acp.send_prompt(&text)?;
                Ok("acp".into())
            }
            Interrupt { .. } => {
                acp.interrupt()?;
                Ok(String::new())
            }
            Status { .. } => {
                serde_json::to_string(&acp.status()).map_err(|error| error.to_string())
            }
            Answer {
                prompt_id,
                choice,
                text,
                ..
            } => {
                acp.answer(&prompt_id, choice, text.as_deref())?;
                Ok("acp".into())
            }
            Key { key, .. } => {
                if key == "Escape" {
                    acp.interrupt()?;
                }
                Ok(String::new())
            }
            Screen { .. } | Capture { .. } | Resize { .. } => Ok(String::new()),
            Spawn { .. } | SpawnAcp { .. } | List | Close { .. } | Attach { .. } => unreachable!(),
        },
        Child::Pty(hosted) => {
            let (bytes, reply_out) = match request {
                FlowRing { .. } if !hosted.chair || hosted.foreground_job().is_none() => {
                    return Err("swarm: cannot verify the running chair".into());
                }
                Ring { text, .. } | FlowRing { text, .. } => (text.into_bytes(), "pty"),
                Write { text, .. } => (text.into_bytes(), ""),
                Interrupt { .. } => (
                    key_bytes("Escape", lock(&hosted.parser).screen().application_cursor()),
                    "",
                ),
                Status { .. } => return Ok(String::new()),
                Answer { .. } => return Ok("pty".into()),
                Key { key, .. } => (
                    key_bytes(&key, lock(&hosted.parser).screen().application_cursor()),
                    "",
                ),
                Screen { .. } => return Ok(screen(&lock(&hosted.parser))),
                Capture { .. } => return Ok(capture(&mut lock(&hosted.parser))),
                Resize { size, .. } => {
                    let (rows, cols) = size.dimensions();
                    attach::resize(&hosted.master, &hosted.parser, rows, cols);
                    return Ok(String::new());
                }
                Spawn { .. } | SpawnAcp { .. } | List | Close { .. } | Attach { .. } => {
                    unreachable!()
                }
            };
            hosted
                .input
                .try_send(bytes)
                .map(|()| reply_out.to_owned())
                .map_err(|error| match error {
                    std::sync::mpsc::TrySendError::Full(_) => {
                        format!("swarm pty: pane pty:{session}:{n} reads no input")
                    }
                    std::sync::mpsc::TrySendError::Disconnected(_) => {
                        format!("swarm pty: pane pty:{session}:{n} takes no input")
                    }
                })
        }
    }
}
