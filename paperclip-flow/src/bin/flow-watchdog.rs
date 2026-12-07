use paperclip_flow::{
    agent_user, ask,
    cli::{
        AGENT_ID, API_URL, APPROVE_PUSH, FREE, KEYCHAIN, LIST, ONCE, PAPERCLIP_AUTH, PUSH_APPROVED,
        PUSH_REFUSED, REFUSE_PUSH, RESOLVE, ROTATE, RUN, STATE_DIR, STOP, TICK_SECS, TURN_ON,
        is_help,
    },
    group::{self, StopError},
    killswitch, needs,
    paperclip::{BOARD_KEY_ENV, Client, path_id},
    paperclip_auth, push_answer,
    resolve::{self, Choice},
    runfile::{self, LockedRun, Outcome, Settlement, field, unix_secs},
};
use std::{
    collections::HashSet,
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::{Duration, Instant},
};

const PROGRAM: &str = "flow-watchdog";
const GRACE_SECS: u64 = 30;
const WRAPPER_GONE: &str = "wrapper process is gone";
const WRAPPER_EXPIRED: &str = "wrapper missed the settlement deadline";
const OWNER_STOP_CLEANUP: &str = "owner stop";
const UNPROVEN: &str = "group identity not proven; processes may remain";
const UNREADABLE: &str = "run file unreadable; processes may remain";
const TICK_DEFAULT_SECS: u64 = 15;
/// A start lock that another process holds is not waited for.
const START_TRY: Duration = Duration::from_millis(50);
/// The ask-first sweep's deadline for all its Paperclip calls.
const ASK_SWEEP: Duration = Duration::from_secs(5);

enum Action {
    Run(Duration),
    Once,
    List,
    Stop,
    TurnOn,
    Resolve {
        source: String,
        delivery_id: String,
        choice: Choice,
    },
    Free {
        issue: String,
        api_url: String,
        agent: String,
    },
    /// The owner's answer to a push that flow-wrap held back: approve or refuse.
    Push {
        run_id: String,
        approve: bool,
    },
    PaperclipAuth {
        keychain: Option<PathBuf>,
        rotate: bool,
    },
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1).peekable();
    if args.peek().is_some_and(|arg| is_help(arg)) {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }
    let Some((state, action)) = parse(args) else {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    };

    match run(&state, action) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("flow-watchdog: {error}");
            ExitCode::FAILURE
        }
    }
}

fn usage() -> String {
    let choices = Choice::WIRE_NAMES
        .iter()
        .map(|word| word.replace('_', "-"))
        .collect::<Vec<_>>()
        .join(" | ");
    format!(
        "usage: flow-watchdog {STATE_DIR} DIR <{RUN} [{TICK_SECS} N] | {ONCE} | {LIST} | {STOP} | {TURN_ON} | {RESOLVE} SOURCE DELIVERY_ID ({choices}) | {FREE} ISSUE_ID {API_URL} URL {AGENT_ID} ID | {APPROVE_PUSH} RUN_ID | {REFUSE_PUSH} RUN_ID | {PAPERCLIP_AUTH} [{KEYCHAIN} FILE] [{ROTATE}]>"
    )
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Option<(PathBuf, Action)> {
    if args.next()? != STATE_DIR {
        return None;
    }
    let state = PathBuf::from(args.next()?);

    let action_word = args.next()?;
    let action = match action_word.to_str()? {
        RUN => {
            let seconds = match args.next() {
                None => TICK_DEFAULT_SECS,
                Some(flag) if flag == TICK_SECS => args.next()?.to_str()?.parse().ok()?,
                _ => return None,
            };

            if seconds == 0 {
                return None;
            }
            Action::Run(Duration::from_secs(seconds))
        }

        ONCE => Action::Once,
        LIST => Action::List,
        STOP => Action::Stop,
        TURN_ON => Action::TurnOn,
        APPROVE_PUSH => Action::Push {
            approve: true,
            run_id: args.next()?.into_string().ok()?,
        },
        REFUSE_PUSH => Action::Push {
            approve: false,
            run_id: args.next()?.into_string().ok()?,
        },
        RESOLVE => Action::Resolve {
            source: args.next()?.into_string().ok()?,
            delivery_id: args.next()?.into_string().ok()?,
            choice: Choice::from_cli(args.next()?.to_str()?)?,
        },

        FREE => {
            let issue = args.next()?.into_string().ok()?;
            let (mut api_url, mut agent) = (None, None);

            while let Some(flag) = args.next() {
                match flag.to_str()? {
                    API_URL if api_url.is_none() => {
                        api_url = Some(args.next()?.into_string().ok()?)
                    }
                    AGENT_ID if agent.is_none() => agent = Some(args.next()?.into_string().ok()?),
                    _ => return None,
                }
            }

            Action::Free {
                issue,
                api_url: api_url?,
                agent: agent?,
            }
        }

        PAPERCLIP_AUTH => {
            let (mut keychain, mut rotate) = (None, false);
            while let Some(flag) = args.next() {
                match flag.to_str()? {
                    KEYCHAIN if keychain.is_none() => keychain = Some(PathBuf::from(args.next()?)),
                    ROTATE if !rotate => rotate = true,
                    _ => return None,
                }
            }
            Action::PaperclipAuth { keychain, rotate }
        }
        _ => return None,
    };
    args.next().is_none().then_some((state, action))
}

fn run(state: &Path, action: Action) -> io::Result<()> {
    match action {
        Action::Run(tick) => {
            let mut kept = Kept::default();
            let mut asks = ask::Memory::default();
            loop {
                if let Err(error) = once(state, tick.as_secs(), &mut kept, &mut asks) {
                    eprintln!("flow-watchdog: {error}");
                }
                thread::sleep(tick);
            }
        }

        Action::Once => once(
            state,
            TICK_DEFAULT_SECS,
            &mut Kept::default(),
            &mut ask::Memory::default(),
        ),
        Action::Stop => {
            println!("{}", killswitch::stop(state)?.to_json());
            Ok(())
        }

        Action::TurnOn => {
            if let Some(notice) = killswitch::turn_on(state).map_err(io::Error::other)? {
                println!("{notice}");
            }
            Ok(())
        }
        Action::Resolve {
            source,
            delivery_id,
            choice,
        } => resolve::request_delivery(state, &source, &delivery_id, choice)
            .map_err(io::Error::other),

        // main prints this error; git's text in it already went through `relay`'s error_line.
        Action::Push { run_id, approve } => answer_push(state, &run_id, approve),

        Action::List => {
            for entry in needs::list(state)? {
                println!("{entry}");
            }
            Ok(())
        }

        Action::Free {
            issue,
            api_url,
            agent,
        } => {
            path_id(&issue)?;
            path_id(&agent)?;

            let key = match env::var(BOARD_KEY_ENV) {
                Ok(value) if !value.is_empty() => Some(value),
                Ok(_) | Err(env::VarError::NotPresent) => None,
                Err(env::VarError::NotUnicode(_)) => {
                    return Err(io::Error::other(format!("{BOARD_KEY_ENV} is invalid")));
                }
            };
            Client::new(&api_url, key.as_deref(), None)?.free(&issue, &agent)
        }

        Action::PaperclipAuth { keychain, rotate } => {
            let stored = paperclip_auth::make_board_key(state, rotate, keychain.as_deref())?;

            println!("{}", stored.message());
            Ok(())
        }
    }
}

/// Approve or refuse the push of a run that Needs-you holds (a CI change, no remote, or no push
/// access): flow-wrap does the same fixed push, to the remote or the owner's fork, or removes the
/// run's ref, and the entry is then handled.
/// The answer's progress is in `push-answers/<run_id>.json`, which the page shows.
fn answer_push(state: &Path, run_id: &str, approve: bool) -> io::Result<()> {
    path_id(run_id)?;
    let entry = needs::held_push(state, run_id)?
        .ok_or_else(|| io::Error::other("no open push waits for this run"))?;
    if let push_answer::Claim::Running =
        push_answer::claim(state, run_id, approve, Some(std::process::id()))?
    {
        return Err(io::Error::other("a push answer is already running"));
    }

    let result = run_push_answer(state, run_id, approve).and_then(|()| {
        needs::set_handled(state, &entry, true, unix_secs()).map_err(io::Error::other)
    });
    match &result {
        Ok(()) => push_answer::clear(state, run_id)?,
        Err(error) => push_answer::fail(state, run_id, &error.to_string())?,
    }
    result
}

/// flow-wrap's push or ref removal. Each line of its stderr reaches flow-watchdog's own as it
/// comes, with no URL login, and its last line is the error that the answer file keeps.
fn run_push_answer(state: &Path, run_id: &str, approve: bool) -> io::Result<()> {
    let wrap = env::current_exe()?.with_file_name("flow-wrap");
    let mode = if approve { PUSH_APPROVED } else { PUSH_REFUSED };
    let mut child = std::process::Command::new(wrap)
        .arg(mode)
        .arg(STATE_DIR)
        .arg(state)
        .arg(run_id)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::piped())
        .spawn()?;

    let stderr = child.stderr.take().expect("stderr is piped");
    let relayed = push_answer::relay(io::BufReader::new(stderr), io::stderr().lock());
    // Wait on every path: the claim must stay while flow-wrap can still push.
    let status = child.wait()?;
    let last = relayed?;
    if status.success() {
        return Ok(());
    }
    Err(io::Error::other(last.unwrap_or_else(|| {
        format!("flow-wrap {mode} failed ({status})")
    })))
}

/// One tick. A failed scan writes no check, so the watchdog looks dead while it cannot settle
/// runs. A failed sweep of the run folders still writes it, because the scan settled the runs;
/// its error is returned after the check.
fn once(state: &Path, tick_secs: u64, kept: &mut Kept, asks: &mut ask::Memory) -> io::Result<()> {
    scan(state)?;
    let swept = sweep_homes(state, kept);
    runfile::write_watchdog_check(state, tick_secs)?;
    // Ask-first requests come after the run pass; an error here is one line and never stops
    // the run pass or the check.
    if let Err(error) = ask::sweep(state, unix_secs(), Instant::now() + ASK_SWEEP, asks) {
        eprintln!("{PROGRAM}: ask-first sweep failed ({error})");
    }
    swept
}

/// Remove `homes/<run_id>` of each run with no active record: it settled, or it was never
/// recorded. A start of flow-wrap holds the run's start lock while it makes the folder, and then
/// holds the folder until it has removed it, so a folder whose start lock or folder lock is held
/// is skipped; the sweep holds the start lock itself while it removes a folder. Any process of
/// the run's box that is still alive is stopped first. This covers a wrapper that died without
/// its own cleanup, also before a restart of the Mac. A folder that it cannot remove it tries
/// once and reports once, and it tries again only after a restart, so a stuck folder adds no
/// line at each tick; the owner removes it by hand. A folder whose box sudo or the agent side
/// did not stop is kept and tried at each tick, and reported once, until sudo works again.
fn sweep_homes(state: &Path, kept: &mut Kept) -> io::Result<()> {
    let entries = match fs::read_dir(runfile::homes(state)) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        entries => entries?,
    };

    for entry in entries {
        let name = entry?.file_name();
        // A name that is no run ID, such as Finder's `.DS_Store`, is not a run folder.
        let Some((run_id, home)) = name
            .to_str()
            .and_then(|id| Some((id, runfile::home(state, id).ok()?)))
        else {
            continue;
        };

        if kept.given_up.contains(run_id) {
            continue;
        }
        let start = match runfile::start_lock(state, run_id, Instant::now() + START_TRY) {
            Err(error) if error.kind() == io::ErrorKind::TimedOut => continue,
            start => start,
        };
        if runfile::home_is_held(&home) {
            continue;
        }

        let removed = start.and_then(|_start| {
            let guard = LockedRun::acquire(runfile::path(state, run_id)?)?;
            if guard.active()?.is_some() {
                return Ok(());
            }
            sweep_folder(run_id, &home)?;
            agent_user::remove_run_folder(PROGRAM, &home)
        });

        match removed {
            Ok(()) => {
                kept.waiting.remove(run_id);
            }
            Err(error) if agent_user::not_taken(&error) => {
                if kept.waiting.insert(run_id.to_owned()) {
                    eprintln!(
                        "{PROGRAM}: the run folder of {run_id} stays: {error}, and its box may \
                         still hold processes of the agent user; run agent-user.sh check, and a \
                         later sweep removes the folder once sudo works"
                    );
                }
            }
            Err(error) => {
                eprintln!(
                    "{PROGRAM}: could not remove the run folder of {run_id} ({}); no further try \
                     until flow-watchdog restarts",
                    error.kind()
                );
                kept.given_up.insert(run_id.to_owned());
            }
        }
    }
    Ok(())
}

/// The run folders that sweep_homes keeps: the ones it gave up until a restart, and the ones it
/// reported once and tries again at each tick.
#[derive(Default)]
struct Kept {
    given_up: HashSet<String>,
    waiting: HashSet<String>,
}

/// Stop what is left of a run folder's box before its removal. When sudo or the agent side does
/// not take the sweep, the owner's own box stop stands in only for a folder that cannot hold a
/// box of the agent user (agent_user::owner_may_stand_in); the owner cannot see that user's
/// processes. Else the error keeps the folder and its box marker.
fn sweep_folder(run_id: &str, home: &Path) -> io::Result<()> {
    match agent_user::sweep(home) {
        Err(error) if agent_user::not_taken(&error) && agent_user::owner_may_stand_in(home)? => {
            eprintln!("{PROGRAM}: {error} for {run_id}; the owner stops its box");
            group::stop_boxed(home)
        }
        swept => swept,
    }
}

fn scan(state: &Path) -> io::Result<()> {
    let mut result = Ok(());
    for path in runfile::scan(state, false)? {
        let outcome = path.and_then(|path| inspect(state, &path));
        if outcome.is_err() {
            result = outcome;
        }
    }
    result
}

fn inspect(state: &Path, path: &Path) -> io::Result<()> {
    let guard = LockedRun::acquire_reporting_wait(path.to_path_buf(), || {
        eprintln!("flow-watchdog: waiting for run lock");
    })?;

    if guard.settled()?.is_some() {
        return guard.remove_active();
    }

    let (run, mut record) = match guard.verified_active(state) {
        Ok(Some(active)) => active,
        Ok(None) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            return quarantine(state, path, guard);
        }
        Err(error) => return Err(error),
    };

    let pending_cleanup = !record[field::SETTLED].is_null();
    let expired = unix_secs() > run.deadline_unix_secs.saturating_add(GRACE_SECS);
    let wrapper_alive = group::identity(run.wrapper_pid)
        .ok()
        .flatten()
        .is_some_and(|wrapper| {
            run.wrapper_start_marker
                .is_none_or(|marker| wrapper.start_marker == marker)
        });

    let cleanup_proof = [WRAPPER_GONE, WRAPPER_EXPIRED, OWNER_STOP_CLEANUP]
        .into_iter()
        .find(|cause| record[field::WATCHDOG_CLEANUP_CAUSE] == *cause);
    let trigger = if pending_cleanup {
        "wrapper left cleanup unconfirmed"
    } else if let Some(cause) = cleanup_proof {
        cause
    } else if !wrapper_alive {
        WRAPPER_GONE
    } else if expired {
        WRAPPER_EXPIRED
    } else {
        return Ok(());
    };

    let leader_mismatch = group::leader_changed(run.pgid, run.leader_start_unix_secs);
    let (cleaned, cause) = if let Some(cause) = cleanup_proof {
        (true, cause)
    } else if leader_mismatch {
        (false, UNPROVEN)
    } else if pending_cleanup && group::is_empty(run.pgid) {
        (true, trigger)
    } else if killswitch::sweep_box(state, &run.run_id) && group::is_empty(run.pgid) {
        // The owner cannot signal the agent user's processes, so the agent side stops the box
        // first; sudo then ends with its command, and an empty group proves the stop.
        (true, trigger)
    } else {
        stop_outcome(group::stop_verified(run.pgid, &run.group_members), trigger)
    };

    if pending_cleanup {
        // An earlier settlement owns the result. Retry only proved cleanup.
        if cleaned {
            guard.move_to_settled(&record)?;
        }
        return Ok(());
    }

    let cmd_started = record[field::CMD_STARTED].is_u64();
    let publish_started = record[field::PUBLISH_STARTED].is_u64();
    let owner_stop = match cleanup_proof {
        Some(saved_cause) => saved_cause == OWNER_STOP_CLEANUP,
        None => cmd_started && guard.owner_stop_claimed(PROGRAM, state, &run.run_id, &mut false),
    };

    // A retry cannot prove an empty group or let a late stop claim change the entry.
    if cleaned && cleanup_proof.is_none() {
        let saved_cause = if owner_stop {
            OWNER_STOP_CLEANUP
        } else {
            cause
        };
        record[field::WATCHDOG_CLEANUP_CAUSE] = saved_cause.into();
        guard.write_active(&record)?;
    }

    let mut result = Settlement::new(Outcome::Blocked, cause);
    if cmd_started {
        result.command_result = "command exit not observed".into();
    }
    if publish_started {
        result.publish_result = Some("publish exit not observed".into());
    }
    if owner_stop {
        result.apply_owner_stop(publish_started);
    }

    let run_fields = (
        run.issue_id.as_str(),
        run.run_id.as_str(),
        record[field::ISSUE_KEY].as_str(),
    );
    let write_need = |kind, cause| {
        let entry = needs::settlement_entry(run_fields, kind, cause, &result);
        needs::append_or_report(PROGRAM, state, entry).map(|_| ())
    };

    let stopped = if owner_stop {
        write_need(Outcome::Stopped.as_str(), &result.cause)
    } else {
        Ok(())
    };
    let cleanup = if !cleaned {
        write_need(needs::PROCESSES_MAY_REMAIN, cause)
    } else if !owner_stop {
        write_need("wrapper_gone", cause)
    } else {
        Ok(())
    };
    stopped.and(cleanup)?;

    record[field::SETTLED] = result.to_json();
    guard.move_to_settled(&record)
}

fn quarantine(state: &Path, path: &Path, _guard: LockedRun) -> io::Result<()> {
    let run_id = path.file_stem().unwrap_or_default().to_string_lossy();
    let entry = needs::Entry::new(
        "",
        &run_id,
        needs::RUN_FILE_UNREADABLE,
        UNREADABLE,
        unix_secs(),
    );
    needs::append_or_report(PROGRAM, state, entry)?;
    fs::rename(path, runfile::invalid_path(path))?;
    eprintln!("{PROGRAM}: {UNREADABLE} ({})", io::ErrorKind::InvalidData);
    Ok(())
}

/// Whether a group stop is proved, and the cause to record for the run.
fn stop_outcome(stopped: Result<bool, StopError>, trigger: &'static str) -> (bool, &'static str) {
    match stopped {
        Ok(true) => (true, trigger),
        Ok(false) => (false, UNPROVEN),
        Err(error) => (false, report_stop_error(error)),
    }
}

fn report_stop_error(error: StopError) -> &'static str {
    let reason = match error {
        StopError::Listing(_) => "watchdog could not list group members; processes may remain",
        StopError::Signal(_) => "watchdog could not signal the process group; processes may remain",
        StopError::NotStopped => {
            "watchdog could not confirm the group stopped; processes may remain"
        }
    };
    eprintln!("flow-watchdog: {reason} ({})", error.kind());
    reason
}
