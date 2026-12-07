//! The publish steps (owner decisions m13 and m15). After the agent's command succeeds and its
//! other processes are stopped, git inside the agent profile commits what the agent left
//! uncommitted and writes a bundle of the copy's HEAD; outside the box, flow-wrap fetches it
//! into `refs/flow/<run_id>` of the trusted clone with every object checked; then one fixed push
//! sends that ref to `flow/<run_id>` on the trusted clone's remote, under the publish profile.
//! A run whose commits change a CI file, or whose remote the owner's GitHub login cannot push to,
//! pushes nothing until the owner approves it (owner decisions m15 and m16).

use super::{
    PROGRAM,
    boundary::{Publish, Push},
    commands::{
        Failure, Gated, LOCK_FD, SIGNALLED, STEP, TOKEN_FD, describe_exit, release,
        required_active_record, spawn_gated, stop_signalled, wait_recorded,
    },
    git::{self, EMAIL, FORK_REMOTE, NAME, REMOTE, RUN_REF_PREFIX, Use},
    start_env::gh_env,
};
use paperclip_flow::{
    group, lock,
    needs::{CI_CHANGE, NEEDS_FORK, NO_REMOTE},
    runfile::{self, LockedRun, RunFile, Settlement, field, unix_secs},
};
use serde_json::{Value, json};
use std::{
    ffi::OsString,
    fs::File,
    io::{self, Read, Seek, SeekFrom, Write},
    os::fd::{AsRawFd, OwnedFd},
    path::Path,
    process::{Child, ExitStatus, Stdio},
    time::{Duration, Instant},
};

#[path = "approve.rs"]
mod approve;
#[path = "bundle.rs"]
mod bundle;
pub(super) use approve::approved;
pub(super) use bundle::{Bundled, bundle};

/// A Needs-you cause names at most this many CI files, each one cut to MAX_NAME characters.
const MAX_NAMED: usize = 10;
const MAX_NAME: usize = 120;
/// `gh api` of the remote's push access (owner decision m16).
const ACCESS_TIMEOUT: Duration = Duration::from_secs(10);
/// The Unicode format characters (general category Cf, Unicode 16), such as U+202E, which turns
/// the text after it around; Rust's char has no test for the category.
const FORMAT_CHARS: [(char, char); 20] = [
    ('\u{ad}', '\u{ad}'),
    ('\u{600}', '\u{605}'),
    ('\u{61c}', '\u{61c}'),
    ('\u{6dd}', '\u{6dd}'),
    ('\u{70f}', '\u{70f}'),
    ('\u{890}', '\u{891}'),
    ('\u{8e2}', '\u{8e2}'),
    ('\u{180e}', '\u{180e}'),
    ('\u{200b}', '\u{200f}'),
    ('\u{202a}', '\u{202e}'),
    ('\u{2060}', '\u{2064}'),
    ('\u{2066}', '\u{206f}'),
    ('\u{feff}', '\u{feff}'),
    ('\u{fff9}', '\u{fffb}'),
    ('\u{110bd}', '\u{110bd}'),
    ('\u{110cd}', '\u{110cd}'),
    ('\u{13430}', '\u{1343f}'),
    ('\u{1bca0}', '\u{1bca3}'),
    ('\u{1d173}', '\u{1d17a}'),
    ('\u{e0001}', '\u{e007f}'),
];

/// Text that the agent chose, such as a file name or a step's errors, as it may go into a
/// cause that a terminal and the Needs-you page show: each control character, such as ESC or a
/// line feed, each format character, and the line and paragraph separators U+2028 and U+2029
/// become `?`, and the text is cut after `max` characters.
fn printable(text: &str, max: usize) -> String {
    let hidden = |c: char| {
        c.is_control()
            || matches!(c, '\u{2028}' | '\u{2029}')
            || FORMAT_CHARS
                .iter()
                .any(|&(first, last)| (first..=last).contains(&c))
    };

    let mut shown: String = text
        .chars()
        .take(max)
        .map(|c| if hidden(c) { '?' } else { c })
        .collect();
    if text.chars().nth(max).is_some() {
        shown.push_str("...");
    }
    shown
}

/// Record the group of the step that runs now as the run's group, so Stop and flow-watchdog
/// reach it, unless the owner has stopped the run. `more` adds fields to the same write.
fn record_step(
    path: &Path,
    state: &Path,
    record: &mut RunFile,
    pid: i32,
    reported_stop_claim_error: &mut bool,
    more: impl FnOnce(&mut Value),
) -> Result<(), &'static str> {
    let leader_start = group::process_start(pid).ok().flatten();
    let members = group::members(pid).map(|members| members.known);
    let (Some(leader_start), Ok(members)) = (leader_start, members) else {
        return Err("step identity unavailable");
    };

    let guard = LockedRun::acquire(path.to_path_buf()).map_err(|_| "run lock unavailable")?;
    let mut data = live_record(&guard, state, &record.run_id, reported_stop_claim_error)?;
    record.pgid = pid;
    record.leader_start_unix_secs = leader_start;
    record.group_members = members;
    data[field::PGID] = json!(pid);
    data[field::LEADER_START] = json!(leader_start);
    data[field::GROUP_MEMBERS] = record.members_json();
    more(&mut data);
    guard
        .write_active(&data)
        .map_err(|_| "step start could not be recorded")
}

/// Start a gated step, record it as the run's group, and let it run. A step that could not be
/// recorded is stopped before it ran.
fn start_step(
    gated: Gated,
    path: &Path,
    state: &Path,
    record: &mut RunFile,
    reported_stop_claim_error: &mut bool,
    more: impl FnOnce(&mut Value),
) -> Result<Child, &'static str> {
    let (mut child, mut gate) = spawn_gated(gated)?;
    let pid = child.id() as i32;
    let started = record_step(path, state, record, pid, reported_stop_claim_error, more)
        .and_then(|()| release(&mut gate).map_err(|_| "step gate failed"));

    if let Err(cause) = started {
        let _ = child.kill();
        let _ = child.wait();
        return Err(cause);
    }
    Ok(child)
}

/// Wait for a recorded step, then stop what it left in its group and reap it.
fn finish_step(
    child: Child,
    path: &Path,
    record: &mut RunFile,
    deadline: Instant,
) -> Result<Option<ExitStatus>, &'static str> {
    let status = wait_recorded(path, record, child.id() as i32, deadline);
    end_step(child)?;
    status
}

/// Stop what a step left in its group, kill its leader if it still runs, and reap it.
fn end_step(mut child: Child) -> Result<(), &'static str> {
    let stopped = group::stop(&child);
    let _ = child.kill();
    let _ = child.wait();
    stopped.map_err(|_| "the step's processes could not be stopped")
}

/// The remote that the fixed push sends to: its name, its URL as the config names it, and the
/// GitHub token that the access check used, read once (none for another host).
pub(super) struct Remote {
    pub(super) name: &'static str,
    pub(super) url: String,
    pub(super) token: Option<String>,
}

/// Take the bundle into the trusted clone, outside the box, and check that the push may run: it
/// is a bundle file, every object passes git's check, no proxy URL holds a login, the remote
/// exists, the owner's GitHub login may push to it (owner decision m16), and no CI file changes
/// (owner decision m15). A refused push keeps the run's ref, so the owner's approval can push it
/// later; the access answer goes into `result`, so the approval uses the same answer.
pub(super) fn take(
    plan: &Publish,
    run_id: &str,
    deadline: Instant,
    result: &mut Settlement,
) -> Result<Remote, Failure> {
    let work = &plan.push.work;
    if !git::is_bundle(&plan.bundle) {
        return Err("publish: the bundle step wrote no git bundle".into());
    }

    let fetched = git::fetch(work, &plan.bundle, run_id, deadline);
    if stop_signalled() {
        return Err(SIGNALLED.into());
    }
    fetched.map_err(|error| format!("publish: the agent's work was not taken: {error}"))?;
    proxy_refusal(&plan.push)?;

    let changed = git::changed_paths(work, plan.base.as_deref(), run_id, deadline)
        .map_err(|error| format!("publish: the changed files could not be listed: {error}"))?;
    let ci: Vec<_> = changed
        .iter()
        .filter(|path| git::is_ci_file(path))
        .collect();

    let url = git::remote_url(work, REMOTE, deadline)
        .map_err(|error| format!("publish: the remote could not be read: {error}"))?;
    let Some(url) = url else {
        return Err(Failure {
            cause: format!(
                "work folder has no remote {REMOTE}; the work is kept in {RUN_REF_PREFIX}{run_id}"
            ),
            kind: Some(NO_REMOTE),
        });
    };

    let ci_named = (!ci.is_empty()).then(|| {
        let mut named = ci
            .iter()
            .take(MAX_NAMED)
            .map(|path| printable(path, MAX_NAME))
            .collect::<Vec<_>>()
            .join(", ");
        if ci.len() > MAX_NAMED {
            named.push_str(&format!(" and {} more", ci.len() - MAX_NAMED));
        }
        named
    });

    let token = plan.push.github_token(&url, deadline);
    let access = has_push_access(&plan.push, &url, token.as_deref(), deadline);
    result.push_access = Some(access);
    if !access {
        let ci = ci_named
            .map(|named| format!("; its commits also change CI files ({named})"))
            .unwrap_or_default();
        return Err(Failure {
            cause: format!(
                "not pushed: your GitHub login cannot push to {REMOTE}, or the check failed{ci}; approve to push {RUN_REF_PREFIX}{run_id} to your fork, or refuse"
            ),
            kind: Some(NEEDS_FORK),
        });
    }

    if let Some(named) = ci_named {
        return Err(Failure {
            cause: format!(
                "not pushed: the agent's commits change CI files ({named}); approve or refuse the push of {RUN_REF_PREFIX}{run_id}"
            ),
            kind: Some(CI_CHANGE),
        });
    }
    Ok(Remote {
        name: REMOTE,
        url,
        token,
    })
}

/// Whether the GitHub login `token`, the one that the push uses, may push to the github.com repo
/// of `url`, read outside the box. Another host, no token, or a check that fails counts as no
/// access.
fn has_push_access(push: &Push, url: &str, token: Option<&str>, deadline: Instant) -> bool {
    let deadline = deadline.min(Instant::now() + ACCESS_TIMEOUT);
    let (Some(repo), Some(token)) = (git::github_repo(url), token) else {
        return false;
    };
    git::GhLogin::new(token, &push.tmp)
        .is_ok_and(|login| git::push_access(&repo, &login.env(), deadline))
}

/// A pipe that holds git's https login line, read once by the push's credential helper. Both
/// ends close at exec, so only the descriptor that the push gets at TOKEN_FD reaches it.
fn token_pipe(token: &str) -> io::Result<OwnedFd> {
    let (read, mut write) = io::pipe()?;
    write.write_all(format!("password={token}\n").as_bytes())?;
    Ok(read.into())
}

/// The refusal of a push whose proxy URL holds a login, which its start environment would show.
/// The run and the owner's approval check it before any step that reaches GitHub, such as the
/// access check or the fork.
fn proxy_refusal(push: &Push) -> Result<(), String> {
    match &push.proxy_login {
        Some(name) => Err(format!(
            "push refused: {name} names a proxy with a user or password, which the push's start environment would show to other processes; use a proxy without a login"
        )),
        None => Ok(()),
    }
}

/// The push's start: the publish profile and the fixed push, the environment without a token,
/// the lock and, for an https remote on github.com with a token, the pipe that holds it.
struct PushStart {
    command: Vec<OsString>,
    env: Vec<(OsString, OsString)>,
    fds: Vec<(i32, i32)>,
    /// The token pipe's read end, open until the push has started with its copy.
    _pipe: Option<OwnedFd>,
}

impl PushStart {
    fn new(push: &Push, run_id: &str, remote: &Remote, lock: &File) -> Result<Self, String> {
        proxy_refusal(push)?;
        let https = git::is_github_https(&remote.url);
        let token = remote.token.as_deref().filter(|_| https);
        let mut command = push.sandbox.clone();
        command.extend(git::push_args(run_id, remote.name));

        let mut env = push.env.clone();
        let fixed = git::fixed_config(Use::Push {
            token: token.is_some(),
        });
        env.extend(
            fixed
                .into_iter()
                .map(|(name, value)| (name.into(), value.into())),
        );

        let mut fds = vec![(lock.as_raw_fd(), LOCK_FD)];
        let pipe = token
            .map(token_pipe)
            .transpose()
            .map_err(|_| "push could not start: token pipe failed")?;
        if let Some(pipe) = &pipe {
            fds.push((pipe.as_raw_fd(), TOKEN_FD));
        }
        Ok(Self {
            command,
            env,
            fds,
            _pipe: pipe,
        })
    }

    fn gated<'a>(&'a self, push: &'a Push, out: Stdio, errors: Stdio) -> Gated<'a> {
        Gated {
            command: &self.command,
            env: &self.env,
            cwd: &push.work,
            stdin: Stdio::null(),
            stdout: out,
            stderr: errors,
            fds: self.fds.clone(),
        }
    }
}

/// The push and the publish lock that it holds.
pub(super) struct PublishStep<'a> {
    /// The agent's command, whose group stops before the publish steps.
    pub(super) command: &'a Child,
    pub(super) plan: &'a Publish,
    pub(super) running: Option<Publisher>,
}

pub(super) struct Publisher {
    pub(super) child: Child,
    _lock: File,
    stop_seen_at_exit: Option<bool>,
}

impl Publisher {
    /// Take the publish lock, then start the fixed push in the trusted clone under the publish
    /// profile, recorded as the run's group.
    pub(super) fn spawn(
        push: &Push,
        remote: &Remote,
        record: &mut RunFile,
        state: &Path,
        path: &Path,
        deadline: Instant,
        reported_stop_claim_error: &mut bool,
    ) -> Result<Self, String> {
        let lock = loop {
            let end = deadline.min(Instant::now() + STEP);
            match lock::exclusive(&state.join("publish.lock"), end) {
                Ok(lock) => break lock,
                Err(error) if error.kind() == io::ErrorKind::TimedOut => {
                    if stop_signalled() {
                        return Err(SIGNALLED.into());
                    }

                    let guard = LockedRun::acquire(path.to_path_buf())
                        .map_err(|_| "run lock unavailable")?;
                    live_record(&guard, state, &record.run_id, reported_stop_claim_error)?;

                    if Instant::now() >= deadline {
                        return Err("publish lock wait hit the time limit".into());
                    }
                }
                Err(_) => return Err("publish lock could not be acquired".into()),
            }
        };
        if Instant::now() >= deadline {
            return Err("push hit the time limit before starting".into());
        }

        let start = PushStart::new(push, &record.run_id, remote, &lock)?;

        // git's errors go to flow-wrap's stderr, which Paperclip keeps in the run's log; the
        // token reaches git only through its pipe, so they cannot hold it.
        let gated = start.gated(push, Stdio::null(), Stdio::inherit());
        let child = start_step(
            gated,
            path,
            state,
            record,
            reported_stop_claim_error,
            |data| {
                data[field::PUBLISH_STARTED] = json!(unix_secs());
            },
        )?;
        drop(start);

        Ok(Self {
            child,
            _lock: lock,
            stop_seen_at_exit: None,
        })
    }

    pub(super) fn observe_exit(
        &mut self,
        path: &Path,
        state: &Path,
        run_id: &str,
        reported_stop_claim_error: &mut bool,
    ) -> Result<(), &'static str> {
        let guard = LockedRun::acquire(path.to_path_buf()).map_err(|_| "run lock unavailable")?;
        self.stop_seen_at_exit =
            Some(guard.owner_stop_claimed(PROGRAM, state, run_id, reported_stop_claim_error));
        Ok(())
    }

    pub(super) fn stop_during_publish(&self) -> bool {
        self.stop_seen_at_exit.unwrap_or(true)
    }
}

fn live_record(
    guard: &LockedRun,
    state: &Path,
    run_id: &str,
    reported_stop_claim_error: &mut bool,
) -> Result<Value, &'static str> {
    if guard.owner_stop_claimed(PROGRAM, state, run_id, reported_stop_claim_error) {
        return Err("stopped by you");
    }
    required_active_record(guard)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::{apply_stop_claim, tests::TestState};
    use paperclip_flow::runfile::{self, Outcome, Settlement};
    use std::process::Command;

    #[test]
    fn printable_text_holds_no_control_or_format_character() {
        // A right-to-left override and an isolate would show a CI file name turned around.
        let name = "ci\u{202e}lmy.exe\u{2066}x\u{1b}[2K\n\u{2028}\u{2029}";
        assert_eq!(printable(name, 120), "ci?lmy.exe?x?[2K???");
    }

    #[test]
    fn push_login_reads_the_token_from_its_pipe() {
        use std::os::unix::process::CommandExt;

        let pipe = token_pipe("fixture-token").unwrap();
        let fd = pipe.as_raw_fd();
        let mut fill = Command::new(git::program());
        fill.args(["credential", "fill"])
            .env_clear()
            .envs(git::fixed_config(Use::Push { token: true }));
        // SAFETY: the child only calls dup2 on a descriptor open through spawn.
        unsafe {
            fill.pre_exec(move || match libc::dup2(fd, TOKEN_FD) {
                -1 => Err(io::Error::last_os_error()),
                _ => Ok(()),
            });
        }

        let mut child = fill
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        drop(pipe);
        let request = b"protocol=https\nhost=github.com\n\n";
        child.stdin.take().unwrap().write_all(request).unwrap();
        let output = child.wait_with_output().unwrap();

        let text = String::from_utf8_lossy(&output.stdout);
        assert!(text.contains("password=fixture-token\n"), "{text}");
    }

    #[test]
    fn owner_stop_after_observed_publish_exit_keeps_publish_result() {
        let state = TestState::new();
        let path = runfile::path(&state.0, "run").unwrap();

        let mut publish = Publisher {
            child: Command::new("/bin/sh")
                .args(["-c", "exit 0"])
                .spawn()
                .unwrap(),
            _lock: File::create(state.0.join("publish.lock")).unwrap(),
            stop_seen_at_exit: None,
        };
        let status = publish.child.wait().unwrap();
        let mut reported_stop_claim_error = false;
        publish
            .observe_exit(&path, &state.0, "run", &mut reported_stop_claim_error)
            .unwrap();

        let guard = LockedRun::acquire(path).unwrap();
        guard.claim_stop(&state.0, "run").unwrap();
        let mut result = Settlement::new(Outcome::Done, "finished");
        result.publish_result = Some(describe_exit(status));

        apply_stop_claim(
            &guard,
            &state.0,
            "run",
            publish.stop_during_publish(),
            &mut result,
            &mut reported_stop_claim_error,
        );

        let stored = result.to_json();
        assert_eq!(stored["outcome"], "stopped");
        assert_eq!(stored["publish_result"], "exit 0");
    }
}
