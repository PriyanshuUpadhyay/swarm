//! The account switch (Phase 1b): a claude or codex attempt that exits non-zero after a usage
//! limit continues the same chat on another account, in the same run home and within the same
//! time limit. Each account is tried at most once; with none left, the run parks as `no_account`.
//! The contract is in state/account-switch.md.

use super::{
    boundary::{Account, Agent, Publish},
    commands::{Failure, Gated, SIGNALLED, reap, stop_agent_step, stop_signalled},
    login::{
        CODEX_DIR, Login, PICK_TIMEOUT, TOKEN_ENV, Tried, Why, lasts_until, next_login,
        no_account_cause,
    },
    output::Output,
    publish::start_step,
};
use paperclip_flow::{
    agent_user,
    needs::NO_ACCOUNT,
    runfile::{self, RunFile},
};
use std::{
    ffi::OsString,
    io, mem,
    path::Path,
    process::{Child, Stdio},
    time::{Duration, Instant},
};

/// The least time that the next attempt must have when it starts; with less, the run ends as at
/// its time limit.
const MIN_ATTEMPT: Duration = Duration::from_secs(30);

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
    output: Output,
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
    /// The switch of the first attempt, whose output `output` reads.
    pub(super) fn new(
        account: Account,
        command: Vec<OsString>,
        cmd_len: usize,
        env: Vec<(OsString, OsString)>,
        output: Output,
    ) -> Self {
        Self {
            agent: account.agent,
            account: account.name,
            tried: account.tried,
            command,
            cmd_len,
            env,
            thread: None,
            resumed: false,
            output,
        }
    }

    /// Let the consumer take the last attempt's output, after the run's box has stopped.
    pub(super) fn finish(&self) {
        self.output.finish();
    }
}

impl Attempt {
    /// After a non-zero exit of the running attempt, which `failed` describes: stop its box,
    /// and start the next attempt on another account when its stdout had a usage limit. Err ends
    /// the run: with `failed` when there was no limit, as at the time limit when too little time
    /// is left, or as `no_account` when no account is left.
    pub(super) fn after_failure(&mut self, run: Run, failed: String) -> Result<(), Failure> {
        let deadline = self.deadline;
        let Some(switch) = &mut self.switch else {
            return Err(failed.into());
        };

        // The box holds the pipes open until no process of it runs.
        stop_agent_step(&self.child, &run.plan.run)
            .map_err(|_| "the processes of the agent's box could not be stopped")?;
        let Some(seen) = switch.output.seen_after_stop() else {
            eprintln!("flow-wrap: the agent's output did not end after its box stopped");
            return Err(failed.into());
        };

        let Some(limit) = seen.limit else {
            // codex 0.169 with cli_resume_account_check refuses a thread of another ChatGPT
            // account on stderr, and stdout then holds no thread.started of it.
            if switch.resumed && seen.thread != switch.thread && seen.other_account {
                return Err(Failure {
                    cause: format!(
                        "codex did not continue its thread on account {}: the thread was created with a different ChatGPT account ({failed})",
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

        go_on(&spent, run.state, deadline, PICK_TIMEOUT + MIN_ATTEMPT)?;
        let remaining = deadline.saturating_duration_since(Instant::now()).as_secs();
        let agent = switch.agent;
        let next = next_login(agent, &mut switch.tried, lasts_until(remaining), deadline);
        // A stop or the time limit that comes during the pick wins over its result.
        go_on(&spent, run.state, deadline, MIN_ATTEMPT)?;

        let next = next.map_err(|(kind, cause)| Failure {
            cause: format!("account {spent} hit its usage limit; {cause}"),
            kind: Some(kind),
        })?;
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
        let (stdout, stderr) = switch.output.attempt().map_err(|error| {
            format!("command could not start again on account {name}: no output pipe ({error})")
        })?;
        eprintln!("flow-wrap: account {spent} hit its usage limit; continuing on account {name}");

        let gated = Gated {
            as_agent: true,
            command: &command,
            env: &switch.env,
            cwd: &run.plan.copy,
            stdin: Stdio::inherit(),
            stdout,
            stderr,
            fds: Vec::new(),
        };
        let next = start_step(
            gated,
            run.path,
            run.state,
            run.record,
            run.reported_stop_claim_error,
            |_| (),
        )
        .map_err(|cause| format!("command could not start again on account {name}: {cause}"))?;

        switch.account = name;
        let mut old = mem::replace(&mut self.child, next);
        let _ = reap(&mut old);
        Ok(())
    }
}

/// Ok when the run may go on to another account after `spent` hit its limit: it was not told to
/// stop, the owner did not stop Flow, and at least `needed` is left before `deadline`.
fn go_on(spent: &str, state: &Path, deadline: Instant, needed: Duration) -> Result<(), Failure> {
    if stop_signalled() {
        return Err(SIGNALLED.into());
    }
    if runfile::is_stopped(state) {
        return Err(format!(
            "account {spent} hit its usage limit; Flow is stopped, so no other account started"
        )
        .into());
    }

    let left = deadline.saturating_duration_since(Instant::now());
    if left < needed {
        return Err(format!(
            "account {spent} hit its usage limit with {} s of the time limit left, too little to start on another account",
            left.as_secs()
        )
        .into());
    }
    Ok(())
}

impl Switch {
    /// Give the next attempt `login`: claude's token in its environment; codex's copy in the run
    /// home, written only now that the box has stopped, and never through a link.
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
