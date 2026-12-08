//! The copy of a claude or codex attempt's output for the account switch: flow-wrap copies
//! the CLI's stdout, and codex's stderr, to its own, and reads each line for the events that the
//! switch needs (state/account-switch.md).

use super::{
    boundary::Agent,
    limit::{Limit, codex_other_account, codex_thread, limit_signal},
};
use std::{
    collections::VecDeque,
    io::{self, PipeReader, Read, Write},
    mem,
    process::Stdio,
    sync::{
        Arc, Condvar, Mutex, MutexGuard, PoisonError,
        mpsc::{self, Sender},
    },
    thread,
    time::{Duration, Instant},
};

/// The reader parses a line of at most this many bytes; it copies longer ones unread.
const MAX_LINE: usize = 1024 * 1024;
/// The most that one read of an attempt's output takes.
const CHUNK: usize = 64 * 1024;
/// The copied output that flow-wrap holds for its consumer. With this much held, the reader
/// waits until the consumer takes some, so a consumer that stops reading blocks the CLI on its
/// full pipe, as an inherited stdout did; once the attempt's box has stopped, it no longer waits
/// and drops what is over this.
const MAX_HELD: usize = 1024 * 1024;
/// How long flow-wrap waits, after an attempt's box has stopped, for the reader to reach the
/// end of the attempt's output. The reader no longer waits for the consumer then, so this covers
/// only the read of what the pipe still holds.
const READ_WAIT: Duration = Duration::from_secs(2);
/// How long flow-wrap waits at the end of the run for its consumer to take the copied output.
const FLUSH_WAIT: Duration = Duration::from_secs(10);
/// What the reader saw on one attempt's output: its first usage limit and, for codex, the
/// thread of its first `thread.started` event (stdout) and its refusal of a thread of another
/// account (stderr).
#[derive(Default)]
pub(super) struct Seen {
    pub(super) limit: Option<Limit>,
    pub(super) thread: Option<String>,
    pub(super) other_account: bool,
}

/// One output of the attempts, which flow-wrap copies to its own.
#[derive(Clone, Copy, PartialEq)]
enum Stream {
    Stdout,
    Stderr,
}

impl Seen {
    fn note(&mut self, stream: Stream, agent: Agent, line: &[u8]) {
        if stream == Stream::Stderr {
            self.other_account |= agent == Agent::Codex && codex_other_account(line);
            return;
        }
        if self.limit.is_none() {
            self.limit = limit_signal(agent, line);
        }
        if agent == Agent::Codex && self.thread.is_none() {
            self.thread = codex_thread(line);
        }
    }
}

/// The copies of the attempts' output: stdout, and codex's stderr, which holds its refusal of a
/// thread of another account.
pub(super) struct Output {
    stdout: Copier,
    stderr: Option<Copier>,
}

impl Output {
    /// Start the copies of `agent`'s output, with the first attempt's stdout and stderr. The
    /// threads start before the attempt does: None when the stdout copy cannot start, and the
    /// run then keeps flow-wrap's own stdout and has no switch. A stderr copy that cannot start
    /// leaves stderr inherited.
    pub(super) fn start(agent: Agent) -> Option<(Self, Stdio, Stdio)> {
        let copy = |stream, without: &str| {
            Copier::start(stream, agent)
                .and_then(|copy| Ok((copy.attempt()?, copy)))
                .inspect_err(|error| {
                    eprintln!(
                        "flow-wrap: the reader of the agent's output could not start ({}); {without}",
                        error.kind()
                    );
                })
                .ok()
        };

        let (stdout, out) = copy(Stream::Stdout, "a usage limit ends the run")?;
        let codex = agent == Agent::Codex;
        let refusal = "a refused thread is not named no_account";
        let (stderr, err) = match codex.then(|| copy(Stream::Stderr, refusal)) {
            Some(Some((stderr, err))) => (stderr, Some(err)),
            _ => (Stdio::inherit(), None),
        };
        let output = Self {
            stdout: out,
            stderr: err,
        };
        Some((output, stdout, stderr))
    }

    /// The next attempt's stdout and stderr.
    pub(super) fn attempt(&self) -> io::Result<(Stdio, Stdio)> {
        let stderr = match &self.stderr {
            Some(copy) => copy.attempt()?,
            None => Stdio::inherit(),
        };
        Ok((self.stdout.attempt()?, stderr))
    }

    /// What the running attempt's output showed. Call it once the box has stopped: it waits up
    /// to READ_WAIT for the readers to reach the end of the stdout and the stderr, and None when
    /// one did not, so no reader of an old pipe can feed the next attempt.
    pub(super) fn seen_after_stop(&self) -> Option<Seen> {
        let until = Instant::now() + READ_WAIT;
        let mut seen = self.stdout.wait(until, false)?;
        if let Some(copy) = &self.stderr {
            seen.other_account = copy.wait(until, false)?.other_account;
        }
        Some(seen)
    }
}

impl Drop for Output {
    /// Let the consumer take the rest of the output, after the run's box has stopped. It runs on
    /// every way out of the run, also when the command did not start.
    fn drop(&mut self) {
        let until = Instant::now() + FLUSH_WAIT;
        for copy in [Some(&self.stdout), self.stderr.as_ref()]
            .into_iter()
            .flatten()
        {
            copy.wait(until, true);
        }
    }
}

/// One stream's copy: a reader thread that reads each attempt's pipe, notes each line, and hands
/// the bytes to a writer thread, which writes them to flow-wrap's own stream.
struct Copier {
    shared: Arc<Shared>,
    pipes: Sender<PipeReader>,
}

#[derive(Default)]
struct Shared {
    held: Mutex<Held>,
    changed: Condvar,
}

/// The state that the reader, the writer and the attempt share.
#[derive(Default)]
struct Held {
    /// The bytes that the reader has read and the writer has not yet taken.
    chunks: VecDeque<Vec<u8>>,
    bytes: usize,
    writing: bool,
    /// The running attempt's box has stopped, so the reader no longer waits for the writer.
    drain: bool,
    /// The running attempt's reader has not reached the end of its output.
    reading: bool,
    /// A read of the running attempt's output failed, so `seen` may miss a line.
    failed: bool,
    seen: Seen,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Held> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn wait_while<'a>(
        &self,
        held: MutexGuard<'a, Held>,
        busy: impl FnMut(&mut Held) -> bool,
    ) -> MutexGuard<'a, Held> {
        self.changed
            .wait_while(held, busy)
            .unwrap_or_else(PoisonError::into_inner)
    }
}

impl Copier {
    fn start(stream: Stream, agent: Agent) -> io::Result<Self> {
        let shared = Arc::new(Shared::default());
        let (pipes, next) = mpsc::channel::<PipeReader>();

        let writer = Arc::clone(&shared);
        thread::Builder::new().spawn(move || write_held(&writer, stream))?;
        let reader = Arc::clone(&shared);
        thread::Builder::new().spawn(move || {
            for pipe in next {
                read_pipe(&reader, stream, agent, pipe);
            }
        })?;
        Ok(Self { shared, pipes })
    }

    /// A new pipe for the next attempt, whose read end the reader takes.
    fn attempt(&self) -> io::Result<Stdio> {
        let (read, write) = io::pipe()?;
        {
            let mut held = self.shared.lock();
            held.drain = false;
            held.reading = true;
            held.failed = false;
            held.seen = Seen::default();
        }
        self.pipes
            .send(read)
            .map_err(|_| io::Error::other("the reader has ended"))?;
        Ok(write.into())
    }

    /// Wait until `until` for the reader to reach the end of the attempt's output, which no
    /// process writes once the box has stopped, and with `flushed` also for the writer to write
    /// all of it. What the output showed, or None when the reader did not reach its end or a read
    /// failed.
    fn wait(&self, until: Instant, flushed: bool) -> Option<Seen> {
        let mut held = self.shared.lock();
        held.drain = true;
        self.shared.changed.notify_all();

        loop {
            let busy = held.reading || flushed && (held.writing || !held.chunks.is_empty());
            let left = until.saturating_duration_since(Instant::now());
            if !busy || left.is_zero() {
                break;
            }
            held = match self.shared.changed.wait_timeout(held, left) {
                Ok((held, _)) => held,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        (!held.reading && !held.failed).then(|| mem::take(&mut held.seen))
    }
}

/// Read one attempt's `pipe` to its end. Each line is noted before its bytes wait for the
/// writer, so a consumer that does not read cannot hide a limit.
fn read_pipe(shared: &Shared, stream: Stream, agent: Agent, mut pipe: PipeReader) {
    let mut buffer = vec![0; CHUNK];
    let mut lines = Lines::default();
    let mut failed = false;
    let mut dropped = false;
    loop {
        let read = match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                failed = true;
                break;
            }
        };
        let chunk = &buffer[..read];

        let mut held = shared.lock();
        lines.feed(chunk, |line| held.seen.note(stream, agent, line));
        let mut held = shared.wait_while(held, |held| held.bytes >= MAX_HELD && !held.drain);
        // Only once the box has stopped is this much held: the reader reads on to the end and
        // keeps no more.
        let over = held.bytes >= MAX_HELD;
        if !over {
            held.bytes += read;
            held.chunks.push_back(chunk.to_vec());
            shared.changed.notify_all();
        }
        drop(held);

        if over && !dropped {
            dropped = true;
            eprintln!(
                "flow-wrap: the consumer did not take the agent's output after its box stopped; the output over 1 MiB is dropped"
            );
        }
    }

    let mut held = shared.lock();
    lines.end(|line| held.seen.note(stream, agent, line));
    held.reading = false;
    held.failed = failed;
    shared.changed.notify_all();
}

/// Write what the reader holds to flow-wrap's own `stream`, in order. A failed write drops its
/// bytes, so a consumer that has gone never blocks the CLI.
fn write_held(shared: &Shared, stream: Stream) {
    loop {
        let held = shared.lock();
        let mut held = shared.wait_while(held, |held| held.chunks.is_empty());
        let Some(chunk) = held.chunks.pop_front() else {
            continue;
        };
        held.bytes -= chunk.len();
        held.writing = true;
        shared.changed.notify_all();
        drop(held);

        let _ = match stream {
            Stream::Stdout => {
                let mut stdout = io::stdout().lock();
                stdout.write_all(&chunk).and_then(|()| stdout.flush())
            }
            Stream::Stderr => io::stderr().write_all(&chunk),
        };
        shared.lock().writing = false;
        shared.changed.notify_all();
    }
}

/// The line that a stream's reads have begun, cut into lines of at most MAX_LINE bytes.
#[derive(Default)]
struct Lines {
    line: Vec<u8>,
    too_long: bool,
}

impl Lines {
    /// Add `chunk`, and give each line that it ends to `note`.
    fn feed(&mut self, chunk: &[u8], mut note: impl FnMut(&[u8])) {
        for part in chunk.split_inclusive(|byte| *byte == b'\n') {
            if !self.too_long && self.line.len() + part.len() > MAX_LINE + 1 {
                self.too_long = true;
                self.line.clear();
            }
            if !self.too_long {
                self.line.extend_from_slice(part);
            }

            if part.ends_with(b"\n") {
                if !self.too_long {
                    note(&self.line);
                }
                self.line.clear();
                self.too_long = false;
            }
        }
    }

    /// Give the last line, which no newline ended, to `note`.
    fn end(self, mut note: impl FnMut(&[u8])) {
        if !self.too_long && !self.line.is_empty() {
            note(&self.line);
        }
    }
}
