//! The account switch (Phase 1b): a claude or codex attempt that exits non-zero after a usage
//! limit continues the same chat on another account, in the same run home and within the same
//! time limit. Each account is tried at most once; with none left, the run parks as `no_account`.

use super::{
    boundary::{Account, Agent, Publish},
    commands::{Failure, Gated, SIGNALLED, reap, stop_agent_step, stop_signalled},
    limit::{Limit, codex_thread, limit_signal},
    login::{CODEX_DIR, Login, TOKEN_ENV, Tried, Why, lasts_until, next_login, no_account_cause},
    publish::start_step,
};
use paperclip_flow::{
    agent_user,
    needs::NO_ACCOUNT,
    runfile::{self, RunFile},
};
use std::{
    ffi::OsString,
    io::{self, Read, Write},
    mem,
    path::Path,
    process::{Child, ChildStdout, Stdio},
    sync::mpsc::{self, Receiver},
    thread,
    time::{Duration, Instant},
};

/// The reader parses a stdout line of at most this many bytes; it copies longer ones unread.
const MAX_LINE: usize = 1024 * 1024;
/// How long flow-wrap waits for the reader of an attempt after its box has stopped, so the
/// reader has seen the end of its stdout.
const READ_WAIT: Duration = Duration::from_secs(2);

/// What the reader saw on one attempt's stdout: its first usage limit and, for codex, the
/// thread of its first `thread.started` event.
#[derive(Default)]
struct Seen {
    limit: Option<Limit>,
    thread: Option<String>,
}

impl Seen {
    fn note(&mut self, agent: Agent, line: &[u8]) {
        if self.limit.is_none() {
            self.limit = limit_signal(agent, line);
        }
        if agent == Agent::Codex && self.thread.is_none() {
            self.thread = codex_thread(line);
        }
    }
}

/// The agent's running attempt, and for claude and codex the switch that may start the next one.
pub(super) struct Attempt {
    pub(super) child: Child,
    pub(super) switch: Option<Switch>,
    /// The command's deadline, which every attempt shares.
    pub(super) deadline: Instant,
}

pub(super) struct Switch {
    agent: Agent,
    /// The account of the running attempt.
    account: String,
    tried: Vec<Tried>,
    /// The first attempt's gated command, `sandbox-exec` and CMD, and the number of CMD's words.
    command: Vec<OsString>,
    cmd_len: usize,
    env: Vec<(OsString, OsString)>,
    /// The codex thread that the attempts continue, from the first attempt that made one.
    thread: Option<String>,
    /// Whether the running attempt resumes `thread`.
    resumed: bool,
    seen: Option<Receiver<Seen>>,
}

/// What the start of the next attempt needs from the run.
pub(super) struct Run<'a> {
    pub(super) plan: &'a Publish,
    pub(super) path: &'a Path,
    pub(super) state: &'a Path,
    pub(super) record: &'a mut RunFile,
    pub(super) reported_stop_claim_error: &'a mut bool,
}

impl Switch {
    /// The switch of the first attempt, `child`, whose stdout is a pipe that it reads from now.
    pub(super) fn new(
        account: Account,
        command: Vec<OsString>,
        cmd_len: usize,
        env: Vec<(OsString, OsString)>,
        child: &mut Child,
    ) -> Self {
        Self {
            agent: account.agent,
            account: account.name,
            tried: account.tried,
            seen: child.stdout.take().map(|out| read(account.agent, out)),
            command,
            cmd_len,
            env,
            thread: None,
            resumed: false,
        }
    }

    /// Wait at most READ_WAIT for the reader of the running attempt, so its output has reached
    /// flow-wrap's stdout.
    fn seen(&mut self) -> Seen {
        let seen = self.seen.take();
        seen.and_then(|seen| seen.recv_timeout(READ_WAIT).ok())
            .unwrap_or_default()
    }

    /// Let the reader of the last attempt finish, after the run's box has stopped.
    pub(super) fn finish(&mut self) {
        self.seen();
    }
}

impl Attempt {
    /// After a non-zero exit of the running attempt, which `failed` describes: stop its box,
    /// and start the next attempt on another account when its stdout had a usage limit
    /// (Decision 6). Err ends the run: with `failed` when there was no limit, or as `no_account`
    /// when no account is left.
    pub(super) fn after_failure(&mut self, run: Run, failed: String) -> Result<(), Failure> {
        let deadline = self.deadline;
        let Some(switch) = &mut self.switch else {
            return Err(failed.into());
        };
        // The box holds the pipe open until no process of it runs.
        stop_agent_step(&self.child, &run.plan.run)
            .map_err(|_| "the processes of the agent's box could not be stopped")?;
        let seen = switch.seen();
        let Some(limit) = seen.limit else {
            // codex 0.169 with cli_resume_account_check refuses a thread of another ChatGPT
            // account, and stdout then holds no thread.started of it.
            if switch.resumed && seen.thread != switch.thread {
                return Err(Failure {
                    cause: format!(
                        "codex did not continue its thread on account {}: codex may refuse a thread that another ChatGPT account made ({failed})",
                        switch.account
                    ),
                    kind: Some(NO_ACCOUNT),
                });
            }
            return Err(failed.into());
        };

        let spent = mem::take(&mut switch.account);
        switch.tried.push(Tried {
            name: spent.clone(),
            reset_unix_secs: limit.reset_unix_secs,
            why: Why::Spent,
        });
        if switch.thread.is_none() {
            switch.thread = seen.thread;
        }
        if stop_signalled() {
            return Err(SIGNALLED.into());
        }
        if runfile::is_stopped(run.state) {
            return Err(format!(
                "account {spent} hit its usage limit; Flow is stopped, so no other account started"
            )
            .into());
        }

        let remaining = deadline.saturating_duration_since(Instant::now()).as_secs();
        let agent = switch.agent;
        let next = next_login(agent, &mut switch.tried, lasts_until(remaining), deadline).map_err(
            |(kind, cause)| Failure {
                cause: format!("account {spent} hit its usage limit; {cause}"),
                kind: Some(kind),
            },
        )?;
        let Some((name, login)) = next else {
            return Err(Failure {
                cause: no_account_cause(agent, &switch.tried),
                kind: Some(NO_ACCOUNT),
            });
        };
        switch.use_login(login, &run.plan.run).map_err(|error| {
            format!("the login of account {name} could not be given to the agent ({error})")
        })?;

        let command = switch.next_command();
        eprintln!("flow-wrap: account {spent} hit its usage limit; continuing on account {name}");
        let gated = Gated {
            as_agent: true,
            command: &command,
            env: &switch.env,
            cwd: &run.plan.copy,
            stdin: Stdio::inherit(),
            stdout: Stdio::piped(),
            stderr: Stdio::inherit(),
            fds: Vec::new(),
        };
        let mut next = start_step(
            gated,
            run.path,
            run.state,
            run.record,
            run.reported_stop_claim_error,
            |_| (),
        )
        .map_err(|cause| format!("command could not start again on account {name}: {cause}"))?;

        switch.seen = next.stdout.take().map(|out| read(agent, out));
        switch.account = name;
        let mut old = mem::replace(&mut self.child, next);
        let _ = reap(&mut old);
        Ok(())
    }
}

impl Switch {
    /// Give the next attempt `login`: claude's token in its environment; codex's copy in the run
    /// home, written only now that the box has stopped, and never through a link (Decision 10).
    fn use_login(&mut self, login: Login, run: &Path) -> io::Result<()> {
        match login {
            Login::Claude(token) => {
                let token = OsString::from(token);
                for (name, value) in &mut self.env {
                    if name == TOKEN_ENV {
                        *value = token.clone();
                    }
                }
                Ok(())
            }
            Login::File { content, .. } => {
                agent_user::replace_login_copy(run, CODEX_DIR.1, &content)
            }
            Login::None => Ok(()),
        }
    }

    /// The next attempt's command: claude's CMD with `--continue` at the end; codex's CMD with
    /// `resume <thread>` before its last word, the prompt, as in `codex exec [flags] resume
    /// <THREAD_ID> PROMPT`; or codex's CMD unchanged when no attempt made a thread.
    fn next_command(&mut self) -> Vec<OsString> {
        let mut command = self.command.clone();
        self.resumed = false;
        match (self.agent, &self.thread) {
            (Agent::Claude, _) => command.push("--continue".into()),
            (Agent::Codex, Some(thread)) if self.cmd_len >= 2 => {
                let at = command.len() - 1;
                command.splice(at..at, ["resume".into(), thread.into()]);
                self.resumed = true;
            }
            _ => (),
        }
        command
    }
}

/// Copy an attempt's stdout to flow-wrap's stdout unchanged, and read each line for the events
/// of `agent`. The reader sends what it saw at the end of the stdout. A failed write to
/// flow-wrap's stdout does not stop the copy, so the CLI never blocks on a full pipe.
fn read(agent: Agent, mut out: ChildStdout) -> Receiver<Seen> {
    let (done, seen) = mpsc::channel();
    let reader = thread::Builder::new().spawn(move || {
        let mut stdout = io::stdout();
        let mut seen = Seen::default();
        let mut buffer = vec![0; 64 * 1024];
        let (mut line, mut too_long) = (Vec::new(), false);
        loop {
            let read = match out.read(&mut buffer) {
                Ok(0) => break,
                Ok(read) => read,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            };
            let chunk = &buffer[..read];
            let _ = stdout.write_all(chunk).and_then(|()| stdout.flush());

            for part in chunk.split_inclusive(|byte| *byte == b'\n') {
                if !too_long && line.len() + part.len() > MAX_LINE + 1 {
                    too_long = true;
                    line.clear();
                }
                if !too_long {
                    line.extend_from_slice(part);
                }
                if part.ends_with(b"\n") {
                    if !too_long {
                        seen.note(agent, &line);
                    }
                    line.clear();
                    too_long = false;
                }
            }
        }
        if !too_long && !line.is_empty() {
            seen.note(agent, &line);
        }
        let _ = done.send(seen);
    });
    if let Err(error) = reader {
        eprintln!(
            "flow-wrap: could not start the reader of the agent's output ({})",
            error.kind()
        );
    }
    seen
}
