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
/// The most copied output, in bytes, that flow-wrap holds for its consumer, with the chunk that
/// the writer is writing. A read that would hold more waits until the consumer takes some, so a
/// consumer that stops reading blocks the CLI on its full pipe, as an inherited stdout did. Once
/// the attempt's box has stopped, the reader no longer waits: it drops that whole read and every
/// later read of the attempt, so the consumer gets the output up to a cut and nothing after it.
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
        let copies = [Some(&self.stdout), self.stderr.as_ref()];
        let mut dropped = 0;
        for copy in copies.into_iter().flatten() {
            copy.wait(until, true);
            dropped += copy.shared.lock().dropped;
        }

        // The readers never write to flow-wrap's stderr, so no full or closed stderr can keep
        // them from their end. A stderr copy that still holds output may hold std's stderr lock
        // in a write that waits for the consumer, so the line is left out then.
        let stderr_held = self
            .stderr
            .as_ref()
            .is_some_and(|copy| copy.shared.lock().bytes > 0);
        if dropped > 0 && !stderr_held {
            let _ = writeln!(
                io::stderr(),
                "flow-wrap: the consumer did not take the agent's output after its box stopped; {dropped} bytes over the {MAX_HELD} bytes held were dropped"
            );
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
    /// The bytes of `chunks` and of the chunk that the writer is writing, at most MAX_HELD.
    bytes: usize,
    /// The bytes of all attempts that the reader dropped over MAX_HELD.
    dropped: usize,
    /// The running attempt's box has stopped, so the reader no longer waits for the writer.
    drain: bool,
    read: ReadState,
    seen: Seen,
}

/// How far the reader is in the running attempt's output.
#[derive(Default, PartialEq)]
enum ReadState {
    Reading,
    #[default]
    Ended,
    /// A read failed, so `seen` may miss a line.
    Failed,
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
            held.read = ReadState::Reading;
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
            let busy = held.read == ReadState::Reading || flushed && held.bytes > 0;
            let left = until.saturating_duration_since(Instant::now());
            if !busy || left.is_zero() {
                break;
            }
            held = match self.shared.changed.wait_timeout(held, left) {
                Ok((held, _)) => held,
                Err(poisoned) => poisoned.into_inner().0,
            };
        }
        (held.read == ReadState::Ended).then(|| mem::take(&mut held.seen))
    }
}

/// Read one attempt's `pipe` to its end. Each line is noted before its bytes wait for the
/// writer, so a consumer that does not read cannot hide a limit. The reader writes nothing to
/// flow-wrap's own streams, so it always reaches the end.
fn read_pipe(shared: &Shared, stream: Stream, agent: Agent, mut pipe: PipeReader) {
    let mut buffer = vec![0; CHUNK];
    let mut lines = Lines::default();
    let mut read_state = ReadState::Ended;
    let mut dropping = false;
    loop {
        let read = match pipe.read(&mut buffer) {
            Ok(0) => break,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => {
                read_state = ReadState::Failed;
                break;
            }
        };
        let chunk = &buffer[..read];

        let mut held = shared.lock();
        lines.feed(chunk, |line| held.seen.note(stream, agent, line));
        let over = |held: &Held| held.bytes + read > MAX_HELD;
        let mut held = shared.wait_while(held, |held| over(held) && !held.drain);
        // Only once the box has stopped can a read be over: the reader reads on to the end, and
        // from the first read that is over keeps nothing more of this attempt.
        dropping = dropping || over(&held);
        if dropping {
            held.dropped += read;
        } else {
            held.bytes += read;
            held.chunks.push_back(chunk.to_vec());
            shared.changed.notify_all();
        }
    }

    let mut held = shared.lock();
    lines.end(|line| held.seen.note(stream, agent, line));
    held.read = read_state;
    shared.changed.notify_all();
}

/// Write what the reader holds to flow-wrap's own `stream`, in order. A failed write drops its
/// bytes, so a consumer that has gone never blocks the CLI.
fn write_held(shared: &Shared, stream: Stream) {
    let mut held = shared.lock();
    loop {
        let Some(chunk) = held.chunks.pop_front() else {
            held = shared.wait_while(held, |held| held.chunks.is_empty());
            continue;
        };
        drop(held);

        let _ = match stream {
            Stream::Stdout => {
                let mut stdout = io::stdout().lock();
                stdout.write_all(&chunk).and_then(|()| stdout.flush())
            }
            Stream::Stderr => io::stderr().write_all(&chunk),
        };
        held = shared.lock();
        held.bytes -= chunk.len();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn after_the_box_stops_the_reader_keeps_a_cut_of_at_most_max_held() {
        // Output that the consumer has not taken, and the box has stopped.
        let shared = Shared::default();
        let waiting = MAX_HELD - CHUNK + 1;
        {
            let mut held = shared.lock();
            held.chunks.push_back(vec![0; waiting]);
            held.bytes = waiting;
            held.drain = true;
        }

        // 251 is prime, so a gap of whole reads would not keep the bytes in order.
        let output: Vec<u8> = (0..3 * CHUNK).map(|index| (index % 251) as u8).collect();
        let (pipe, mut write) = io::pipe().unwrap();
        let writer = thread::spawn({
            let output = output.clone();
            move || write.write_all(&output)
        });
        read_pipe(&shared, Stream::Stdout, Agent::Claude, pipe);
        writer.join().unwrap().unwrap();

        let held = shared.lock();
        let kept: Vec<u8> = held.chunks.iter().skip(1).flatten().copied().collect();
        assert!(held.bytes <= MAX_HELD, "{} held", held.bytes);
        assert_eq!(held.bytes, waiting + kept.len());
        assert_eq!(kept.len() + held.dropped, output.len());
        assert!(output.starts_with(&kept));
        assert!(held.read == ReadState::Ended);
    }
}
