use paperclip_flow::{
    cli::{AGENT_ID, API_URL, FREE, LIST, ONCE, RUN, STATE_DIR, TICK_SECS, is_help},
    group::{self, StopError},
    needs,
    paperclip::{BOARD_KEY_ENV, Client, path_id},
    runfile::{self, LockedRun, RunFile, Settlement, unix_secs},
};
use serde_json::Value;
use std::{
    env,
    ffi::OsString,
    fs, io,
    path::{Path, PathBuf},
    process::ExitCode,
    thread,
    time::Duration,
};

const GRACE_SECS: u64 = 30;
const UNPROVEN: &str = "group identity not proven; processes may remain";
const UNREADABLE: &str = "run file unreadable; processes may remain";
const TICK_DEFAULT_SECS: u64 = 15;

enum Action {
    Run(Duration),
    Once,
    List,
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
        "usage: flow-watchdog {STATE_DIR} DIR <{RUN} [{TICK_SECS} N] | {ONCE} | {LIST} | {FREE} ISSUE_ID {API_URL} URL {AGENT_ID} ID>"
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
    let guard = LockedRun::acquire(path.to_path_buf())?;
    if guard.settled()?.is_some() {
        return guard.remove_active();
    }
    let mut record = match guard.active() {
        Ok(Some(record)) => record,
        Ok(None) => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            return quarantine(state, path, guard);
        }
        Err(error) => return Err(error),
    };
    let run = match RunFile::from_json(&record) {
        Ok(run) if runfile::path(state, &run.run_id)? == path => run,
        _ => return quarantine(state, path, guard),
    };

    let pending_cleanup = !record["settled"].is_null();
    let expired = unix_secs() > run.deadline_unix_secs.saturating_add(GRACE_SECS);
    let wrapper_alive = group::identity(run.wrapper_pid)
        .ok()
        .flatten()
        .is_some_and(|wrapper| {
            run.wrapper_start_marker
                .is_none_or(|marker| wrapper.start_marker == marker)
        });
    let trigger = if pending_cleanup {
        "wrapper left cleanup unconfirmed"
    } else if !wrapper_alive {
        "wrapper process is gone"
    } else if expired {
        "wrapper missed the settlement deadline"
    } else {
        return Ok(());
    };
    let owner_stop = !pending_cleanup
        && record["cmd_started_unix_secs"].is_u64()
        && guard.stop_claimed(state, &run.run_id)?;

    let leader_mismatch = group::process_start(run.pgid)
        .is_ok_and(|start| start.is_some_and(|start| start != run.leader_start_unix_secs));
    let (cleaned, cause) = if leader_mismatch {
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

    let mut result = Settlement::new("blocked", cause);
    if record["cmd_started_unix_secs"].is_u64() {
        result.command_result = "command exit not observed".into();
    }
    if record["publish_started_unix_secs"].is_u64() {
        result.publish_result = Some("publish exit not observed".into());
    }
    if owner_stop {
        result.apply_owner_stop();
    }
    record["settled"] = result.to_json();
    guard.move_to_settled(&record)?;
    drop(guard);

    if owner_stop {
        write_need(state, &record, &run, "stopped", &result.cause, &result);
    }
    if !cleaned || !owner_stop {
        let kind = if cleaned {
            "wrapper_gone"
        } else {
            "processes_may_remain"
        };
        write_need(state, &record, &run, kind, cause, &result);
    }
    Ok(())
}

fn write_need(
    state: &Path,
    record: &Value,
    run: &RunFile,
    kind: &str,
    cause: &str,
    result: &Settlement,
) {
    let mut entry = needs::Entry::new(&run.issue_id, &run.run_id, kind, cause, unix_secs());
    entry.issue_key = record["issue_key"].as_str().map(str::to_owned);
    entry.command_result = Some(result.command_result.clone());
    entry.exit_code = result.exit_code.map(i64::from);
    if let Err(error) = needs::upsert(state, entry) {
        eprintln!(
            "flow-watchdog: could not write needs-you entry ({})",
            error.kind()
        );
    }
}

fn quarantine(state: &Path, path: &Path, guard: LockedRun) -> io::Result<()> {
    fs::rename(path, runfile::invalid_path(path))?;
    drop(guard);
    eprintln!(
        "flow-watchdog: {UNREADABLE} ({})",
        io::ErrorKind::InvalidData
    );
    let run_id = path.file_stem().unwrap_or_default().to_string_lossy();
    needs::append_or_report(
        "flow-watchdog",
        state,
        "",
        &run_id,
        "run_file_unreadable",
        UNREADABLE,
    );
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
