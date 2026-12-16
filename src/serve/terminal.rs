//! A terminal per agent and per background shell, over one WebSocket (ADR 0104).
//!
//! A WebSocket cannot carry the bearer header, so the page first asks `/api/terminal/ticket`
//! (bearer-checked) for a ticket. The ticket is random, single use, short-lived, and names its one
//! target, and `/api/terminal?ticket=` reads no other target. An agent's terminal runs the
//! adapter's `attach` in a PTY; a shell's terminal only streams its output file.

use super::*;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use std::sync::atomic::AtomicUsize;
use std::time::Instant;

mod input;

pub(super) const SOCKET_PATH: &str = "/api/terminal";
const TICKET_TTL: Duration = Duration::from_secs(30);
const MAX_TICKETS: usize = 16;
const MAX_LIVE: usize = 8;
/// A live terminal ends only when its viewer leaves, so this is a guess, not a promise.
const RETRY_TERMINAL: Duration = Duration::from_secs(5);
/// How much of a shell's output file a new terminal shows first, and the most one tick reads.
const FILE_TAIL: u64 = 64 * 1024;
/// How often a shell view looks for new output; with `FILE_TAIL` it keeps up to about 128 KiB/s.
const FILE_POLL: Duration = Duration::from_millis(500);
/// How long a hung-up attach gets to restore the window before it is killed.
const HANG_UP_GRACE: Duration = Duration::from_secs(3);

#[derive(Clone, Debug, PartialEq)]
pub(super) enum Target {
    Attach {
        session: String,
        agent: String,
        adapter: String,
        pane: String,
    },
    File(PathBuf),
    /// A workspace shell, by the id the server made (shells.rs).
    Shell(String),
}

static TICKETS: Mutex<Vec<(String, Instant, Target)>> = Mutex::new(Vec::new());
static LIVE: AtomicUsize = AtomicUsize::new(0);

/// A 429 that says when to try again.
fn busy(message: &str, retry_after: Duration) -> Response {
    error_with_retry_after(StatusCode::TOO_MANY_REQUESTS, message, retry_after)
}

/// A new ticket for `target`, or None while `MAX_TICKETS` are pending.
fn mint(target: Target) -> Result<Option<String>, ApiError> {
    let mut tickets = TICKETS.lock().unwrap();
    tickets.retain(|(_, made, _)| made.elapsed() < TICKET_TTL);
    if tickets.len() >= MAX_TICKETS {
        return Ok(None);
    }
    let ticket =
        new_token().map_err(|_| error(StatusCode::INTERNAL_SERVER_ERROR, "ticket failed"))?;
    tickets.push((ticket.clone(), Instant::now(), target));
    Ok(Some(ticket))
}

/// Takes the ticket out, so a second use finds nothing.
fn redeem(ticket: &str) -> Option<Target> {
    let mut tickets = TICKETS.lock().unwrap();
    let at = tickets.iter().position(|(t, _, _)| t == ticket)?;
    let (_, made, target) = tickets.swap_remove(at);
    (made.elapsed() < TICKET_TTL).then_some(target)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TicketRequest {
    session: String,
    #[serde(default)]
    agent: String,
    task: Option<String>,
    shell: Option<String>,
}

pub(super) async fn terminal_ticket(
    State(app): State<App>,
    Json(request): Json<TicketRequest>,
) -> Result<Json<Value>, Response> {
    let target = blocking(move || target(&app, &request))
        .await
        .flatten()
        .map_err(IntoResponse::into_response)?;
    // The oldest pending ticket is gone after TICKET_TTL.
    let ticket = mint(target)
        .map_err(IntoResponse::into_response)?
        .ok_or_else(|| busy("too many terminal tickets", TICKET_TTL))?;
    Ok(Json(json!({ "ticket": ticket })))
}

fn target(app: &Server, request: &TicketRequest) -> Result<Target, ApiError> {
    if let Some(shell) = &request.shell {
        return shells::owned(app, &request.session, shell).map(Target::Shell);
    }
    if let Some(task) = &request.task {
        let path = session_tasks(app, &request.session)
            .into_iter()
            .find(|t| t.id == *task && t.agent == request.agent && t.kind == TaskKind::Shell)
            .and_then(|t| t.output)
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "unknown background shell"))?;
        return output_file(&app.root, &path)
            .map(Target::File)
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "shell output unavailable"));
    }

    let pane = {
        let hub = app.hub.lock().unwrap();
        live_agents(&hub.agents[&request.session])
            .find(|agent| agent["id"] == request.agent.as_str())
            .and_then(|agent| agent["pane"].as_str().map(str::to_string))
    }
    .ok_or_else(|| error(StatusCode::NOT_FOUND, "no live agent"))?;

    let read_failed = || error(StatusCode::INTERNAL_SERVER_ERROR, "database read failed");
    let connection = read_connection(&app.root).map_err(|_| read_failed())?;
    let adapter = swarm::store::adapter_of(&connection, &request.session)
        .map_err(|err| match err.downcast_ref::<rusqlite::Error>() {
            Some(rusqlite::Error::QueryReturnedNoRows) => {
                error(StatusCode::NOT_FOUND, "unknown session")
            }
            _ => read_failed(),
        })?
        .unwrap_or_default();

    // Only this adapter is known to run each agent in a session of its own, so an attach shows
    // just that agent and restores its size (adapters/tmux-swarm.conf).
    if adapter != "tmux-swarm" {
        return Err(error(
            StatusCode::CONFLICT,
            "this chat's panes have no terminal here",
        ));
    }
    Ok(Target::Attach {
        session: request.session.clone(),
        agent: request.agent.clone(),
        adapter,
        pane,
    })
}

/// The canonical path of a Claude task output file this user owns, or None. Claude Code writes
/// them under `/tmp/claude-<uid>/`; the log names the path, so the path is checked, not trusted.
pub(super) fn output_file(root: &Path, path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;
    let uid = std::fs::metadata(root).ok()?.uid();
    let base = Path::new("/tmp")
        .join(format!("claude-{uid}"))
        .canonicalize()
        .ok()?;
    let path = path.canonicalize().ok()?;
    let meta = std::fs::metadata(&path).ok()?;
    (path.starts_with(&base)
        && path
            .extension()
            .is_some_and(|ext| ext == &OUTPUT_SUFFIX[1..])
        && meta.is_file()
        && meta.uid() == uid)
        .then_some(path)
}

#[derive(Deserialize)]
pub(super) struct SocketQuery {
    ticket: String,
}

pub(super) async fn terminal_socket(
    State(app): State<App>,
    Query(query): Query<SocketQuery>,
    upgrade: WebSocketUpgrade,
) -> Response {
    // The slot comes first, so a full server leaves the ticket unspent for the retry.
    let Some(slot) = Slot::take() else {
        return busy("too many terminals", RETRY_TERMINAL);
    };
    let Some(target) = redeem(&query.ticket) else {
        return error(StatusCode::UNAUTHORIZED, "terminal ticket required").into_response();
    };
    let root = app.root.clone();
    let ready = blocking(move || input::lock(&root, &target).map(|guard| (target, guard))).await;
    let (target, guard) = match ready.flatten() {
        Ok(pair) => pair,
        Err(err) => return err.into_response(),
    };

    upgrade.on_upgrade(move |socket| async move {
        let _slot = slot;
        match target {
            Target::Attach { adapter, pane, .. } => {
                let command = attach_command(&app.root, &adapter, &pane);
                attach(command.map_err(|err| err.to_string()), socket, guard).await
            }
            Target::File(path) => follow_file(&app.root, &path, socket).await,
            Target::Shell(id) => attach(Ok(shells::attach_command(&id)), socket, guard).await,
        }
    })
}

/// One of the `MAX_LIVE` terminals. Dropping it gives the place back, also when the upgrade
/// fails (axum drops the callback unrun) or the terminal task panics.
struct Slot;

impl Slot {
    fn take() -> Option<Slot> {
        if LIVE.fetch_add(1, Ordering::SeqCst) >= MAX_LIVE {
            LIVE.fetch_sub(1, Ordering::SeqCst);
            return None;
        }
        Some(Slot)
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        LIVE.fetch_sub(1, Ordering::SeqCst);
    }
}

/// A PTY command with the program, arguments, and environment edits of `command`.
pub(super) fn pty_command(command: &std::process::Command) -> CommandBuilder {
    let mut builder = CommandBuilder::new(command.get_program());
    builder.args(command.get_args());
    for (key, value) in command.get_envs() {
        match value {
            Some(value) => builder.env(key, value),
            None => builder.env_remove(key),
        }
    }
    builder
}

/// The adapter's `attach` for `pane`, ready for a PTY: a terminal type xterm.js draws, UTF-8, and
/// no `TMUX`, since a server started from tmux would make tmux refuse to nest.
pub(super) fn attach_command(
    root: &Path,
    adapter: &str,
    pane: &str,
) -> Result<CommandBuilder, Box<dyn std::error::Error>> {
    let command = swarm::adapter::load(root, adapter)?.attach_command(&[("pane", pane)])?;
    let mut builder = pty_command(&command);
    builder.env_remove("TMUX");
    builder.env_remove("TMUX_PANE");
    builder.env("TERM", "xterm-256color");
    builder.env("LANG", "en_US.UTF-8");
    Ok(builder)
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Control {
    Resize { cols: u16, rows: u16 },
}

fn size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        cols: cols.clamp(2, 1000),
        rows: rows.clamp(2, 500),
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// A writer to the PTY that closes without a key. portable-pty's own writer sends a newline and
/// EOF when it drops; the tmux client passes them on, and the agent's shell reads EOF and exits.
fn pty_writer(
    master: &dyn portable_pty::MasterPty,
) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    let fd = master.as_raw_fd().ok_or("pty has no fd")?;
    // SAFETY: `master` owns `fd` and stays alive for this call; the clone is a new owned fd.
    let owned = unsafe { std::os::fd::BorrowedFd::borrow_raw(fd) }.try_clone_to_owned()?;
    Ok(owned.into())
}

/// Bytes both ways between the socket and a PTY that runs a tmux `attach`. Leaving closes the
/// PTY, which ends only the tmux client; the agent's or the shell's session stays.
async fn attach(
    command: Result<CommandBuilder, String>,
    mut socket: WebSocket,
    guard: Option<Arc<std::fs::File>>,
) {
    let started = command
        .map_err(Box::<dyn std::error::Error>::from)
        .and_then(|command| {
            let pair = native_pty_system().openpty(size(80, 24))?;
            let child = pair.slave.spawn_command(command)?;
            drop(pair.slave);

            let ends = (|| -> Result<_, Box<dyn std::error::Error>> {
                Ok((pair.master.try_clone_reader()?, pty_writer(&*pair.master)?))
            })();
            match ends {
                Ok((reader, writer)) => Ok((pair.master, child, reader, writer)),
                // The attach already runs, so it is ended, not left behind. `hang_up` sleeps, so
                // it runs off the async threads.
                Err(err) => {
                    tokio::task::spawn_blocking(move || hang_up(child));
                    Err(err)
                }
            }
        })
        .map_err(|err| err.to_string());

    let (master, child, mut reader, writer) = match started {
        Ok(parts) => parts,
        Err(err) => {
            let _ = socket
                .send(Message::Text(format!("swarm: {err}\r\n").into()))
                .await;
            return;
        }
    };

    let (output, mut from_pty) = mpsc::channel::<Vec<u8>>(64);
    std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        while let Ok(n) = reader.read(&mut buf) {
            if n == 0 || output.blocking_send(buf[..n].to_vec()).is_err() {
                break;
            }
        }
    });

    // Bounded, so a client that stops reading its input slows the socket instead of growing memory.
    let (input, to_pty) = mpsc::channel::<Vec<u8>>(64);
    let writer_guard = guard.clone();
    std::thread::spawn(move || input::forward(writer, to_pty, writer_guard));

    loop {
        tokio::select! {
            bytes = from_pty.recv() => match bytes {
                Some(bytes) => {
                    if socket.send(Message::Binary(bytes.into())).await.is_err() {
                        break;
                    }
                }
                None => break,
            },

            message = socket.recv() => match message {
                Some(Ok(Message::Binary(bytes))) => {
                    if input.send(bytes.to_vec()).await.is_err() {
                        break;
                    }
                }

                Some(Ok(Message::Text(text))) => {
                    if let Ok(Control::Resize { cols, rows }) = serde_json::from_str(&text) {
                        let _ = master.resize(size(cols, rows));
                    }
                }
                Some(Ok(_)) => {}
                Some(Err(_)) | None => break,
            },
        }
    }

    drop(input);
    drop(from_pty);
    drop(master);
    let _ = socket.send(Message::Close(None)).await;
    let _ = tokio::task::spawn_blocking(move || hang_up(child)).await;
    drop(guard);
}

/// Ends the attach child the way a closed terminal would. A reader thread can still hold the PTY
/// open, so no hangup reaches the child on its own. SIGHUP ends the tmux client, then the verb
/// restores the window size. A child that is still there after that is killed, and it is reaped.
fn hang_up(mut child: Box<dyn portable_pty::Child + Send + Sync>) {
    if let Some(pid) = child.process_id() {
        // SAFETY: kill has no memory preconditions; the PTY child leads its own process group.
        unsafe { libc::kill(-(pid as i32), libc::SIGHUP) };
    }
    let until = Instant::now() + HANG_UP_GRACE;
    while Instant::now() < until {
        if let Ok(Some(_)) = child.try_wait() {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    // The whole group, since the tmux client is a child of the verb's shell.
    match child.process_id() {
        // SAFETY: as above.
        Some(pid) => unsafe {
            libc::kill(-(pid as i32), libc::SIGKILL);
        },
        None => {
            let _ = child.kill();
        }
    }
    let _ = child.wait();
}

/// The checked output file, opened once. The path is checked again, and the open file must be
/// the file the path names, not a link put there after the check; later reads use this handle,
/// so a later swap of the path shows nothing new.
pub(super) fn open_output(root: &Path, path: &Path) -> Option<std::fs::File> {
    open_regular(&output_file(root, path)?)
}

/// `path` opened, if it is still a regular file and not a link. The open does not wait, so a
/// FIFO put at the path after the check cannot hold the thread.
pub(super) fn open_regular(path: &Path) -> Option<std::fs::File> {
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)
        .ok()?;
    let opened = file.metadata().ok()?;
    let named = std::fs::symlink_metadata(path).ok()?;
    (opened.is_file() && opened.dev() == named.dev() && opened.ino() == named.ino()).then_some(file)
}

/// Where the first view starts: the first line inside the last `FILE_TAIL` bytes, so the view
/// does not open inside a character or an escape sequence.
pub(super) fn tail_start(file: &mut std::fs::File) -> std::io::Result<u64> {
    use std::io::{Seek, SeekFrom};
    let start = file.metadata()?.len().saturating_sub(FILE_TAIL);
    if start == 0 {
        return Ok(0);
    }
    file.seek(SeekFrom::Start(start))?;
    let mut head = Vec::new();
    file.take(FILE_TAIL).read_to_end(&mut head)?;
    // A tail with no line break at all starts where it is.
    Ok(head
        .iter()
        .position(|&byte| byte == b'\n')
        .map_or(start, |at| start + at as u64 + 1))
}

/// What the file grew by since `at`, at most `FILE_TAIL` bytes; `at` moves past it. A file that
/// got shorter is read again from the start.
pub(super) fn grown(file: &mut std::fs::File, at: &mut u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Seek, SeekFrom};
    let len = file.metadata()?.len();
    if len < *at {
        *at = 0;
    }
    let mut bytes = Vec::new();
    if len > *at {
        file.seek(SeekFrom::Start(*at))?;
        file.take(FILE_TAIL).read_to_end(&mut bytes)?;
        *at += bytes.len() as u64;
    }
    Ok(bytes)
}

/// A read-only view of a shell's output file: its last part, then whatever it grows by. Input from
/// the socket is dropped, as nothing outside Claude Code can type into its shell.
async fn follow_file(root: &Path, path: &Path, mut socket: WebSocket) {
    // A failed first read says so, not replay the file from its start as if it were new.
    let opened =
        open_output(root, path).and_then(|mut file| Some((tail_start(&mut file).ok()?, file)));
    let Some((mut at, mut file)) = opened else {
        let _ = socket
            .send(Message::Text("swarm: shell output unavailable\r\n".into()))
            .await;
        return;
    };
    let mut tick = tokio::time::interval(FILE_POLL);
    loop {
        tokio::select! {
            _ = tick.tick() => {
                let Ok(bytes) = grown(&mut file, &mut at) else { continue };
                if bytes.is_empty() {
                    continue;
                }
                if socket.send(Message::Binary(bytes.into())).await.is_err() {
                    break;
                }
            }
            message = socket.recv() => match message {
                Some(Ok(_)) => {}
                Some(Err(_)) | None => break,
            },
        }
    }
}

#[cfg(test)]
#[path = "terminal/tests.rs"]
mod tests;
