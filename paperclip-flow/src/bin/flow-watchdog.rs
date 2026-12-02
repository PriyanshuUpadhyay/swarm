use paperclip_flow::{
    cli::{AGENT_ID, API_URL, FREE, LIST, ONCE, RUN, STATE_DIR, TICK_SECS, is_help},
    group::{self, StopError},
    killswitch, needs,
    paperclip::{BOARD_KEY_ENV, Client, path_id},
    resolve::{self, Choice},
    runfile::{self, LockedRun, Outcome, Settlement, field, unix_secs},
};
use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::Duration,
};

const PROGRAM: &str = "flow-watchdog";
const GRACE_SECS: u64 = 30;
const WRAPPER_GONE: &str = "wrapper process is gone";
const WRAPPER_EXPIRED: &str = "wrapper missed the settlement deadline";
const OWNER_STOP_CLEANUP: &str = "owner stop";
const UNPROVEN: &str = "group identity not proven; processes may remain";
const UNREADABLE: &str = "run file unreadable; processes may remain";
const TICK_DEFAULT_SECS: u64 = 15;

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
    format!(
        "usage: flow-watchdog {STATE_DIR} DIR <{RUN} [{TICK_SECS} N] | {ONCE} | {LIST} | stop | turn-on | resolve SOURCE DELIVERY_ID (no-run | run-started) | {FREE} ISSUE_ID {API_URL} URL {AGENT_ID} ID>"
    )
}

fn parse(mut args: impl Iterator<Item = OsString>) -> Option<(PathBuf, Action)> {
    if args.next()? != STATE_DIR {
        return None;
    }
    let state = PathBuf::from(args.next()?);

    let action = match args.next()?.to_str()? {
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
        "stop" => Action::Stop,
        "turn-on" => Action::TurnOn,
        "resolve" => Action::Resolve {
            source: args.next()?.into_string().ok()?,
            delivery_id: args.next()?.into_string().ok()?,
            choice: match args.next()?.to_str()? {
                "no-run" => Choice::NoRun,
                "run-started" => Choice::RunStarted,
                _ => return None,
            },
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
        _ => return None,
    };
    args.next().is_none().then_some((state, action))
}

fn run(state: &Path, action: Action) -> io::Result<()> {
    match action {
        Action::Run(tick) => loop {
            if let Err(error) = once(state, tick.as_secs()) {
                eprintln!("flow-watchdog: {error}");
            }
            thread::sleep(tick);
        },

        Action::Once => once(state, TICK_DEFAULT_SECS),
        Action::Stop => {
            println!("{}", killswitch::stop(state)?.to_json());
            Ok(())
        }
        Action::TurnOn => killswitch::turn_on(state).map_err(io::Error::other),
        Action::Resolve {
            source,
            delivery_id,
            choice,
        } => {
            let id = format!("{source}:{delivery_id}:{}", needs::WAKE_UNKNOWN);
            resolve::request(state, &id, choice).map_err(io::Error::other)
        }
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
    }
}

fn once(state: &Path, tick_secs: u64) -> io::Result<()> {
    scan(state)?;
    runfile::write_watchdog_check(state, tick_secs)
}

fn scan(state: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(runfile::dir(state)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };

    let mut result = Ok(());
    for entry in entries {
        let outcome = (|| {
            let entry = entry?;
            let path = entry.path();

            if entry.file_type()?.is_file() && runfile::is_active(&path) {
                inspect(state, &path)?;
            }
            Ok(())
        })();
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

    let leader_mismatch = group::process_start(run.pgid)
        .is_ok_and(|start| start.is_some_and(|start| start != run.leader_start_unix_secs));
    let (cleaned, cause) = if let Some(cause) = cleanup_proof {
        (true, cause)
    } else if leader_mismatch {
        (false, UNPROVEN)
    } else if pending_cleanup && group::members(run.pgid).is_ok_and(|members| members.is_empty()) {
        (true, trigger)
    } else {
        match group::stop_verified(run.pgid, &run.group_members) {
            Ok(true) => (true, trigger),
            Ok(false) => (false, UNPROVEN),
            Err(error) => (false, report_stop_error(error)),
        }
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
