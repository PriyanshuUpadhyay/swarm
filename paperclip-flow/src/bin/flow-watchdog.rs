use paperclip_flow::{
    cli::{AGENT_ID, API_URL, FREE, LIST, ONCE, RUN, STATE_DIR, TICK_SECS, is_help},
    group::{self, StopError},
    needs,
    paperclip::{BOARD_KEY_ENV, Client, path_id},
    runfile::{self, RunFile, unix_secs},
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
    let run = match RunFile::read(path) {
        Ok(run) => run,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) if error.kind() == io::ErrorKind::InvalidData => {
            return quarantine(state, path);
        }
        Err(error) => return Err(error),
    };
    if runfile::path(state, &run.run_id)? != path {
        return quarantine(state, path);
    }

    let expired = unix_secs() > run.deadline_unix_secs.saturating_add(GRACE_SECS);
    let wrapper_alive = group::identity(run.wrapper_pid)
        .ok()
        .flatten()
        .is_some_and(|wrapper| {
            run.wrapper_start_marker
                .is_none_or(|marker| wrapper.start_marker == marker)
        });
    let trigger = if !wrapper_alive {
        "wrapper process is gone"
    } else if expired {
        "wrapper missed the settlement deadline"
    } else {
        return Ok(());
    };

    let leader_mismatch = group::process_start(run.pgid)
        .is_ok_and(|start| start.is_some_and(|start| start != run.leader_start_unix_secs));
    let (kind, cause) = if leader_mismatch {
        ("processes_may_remain", UNPROVEN)
    } else {
        match group::stop_verified(run.pgid, &run.group_members) {
            Ok(true) => ("wrapper_gone", trigger),
            Ok(false) => ("processes_may_remain", UNPROVEN),
            Err(error) => ("processes_may_remain", report_stop_error(error)),
        }
    };

    needs::append_or_report(
        "flow-watchdog",
        state,
        &run.issue_id,
        &run.run_id,
        kind,
        cause,
    );

    match fs::rename(path, runfile::settled(path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

fn quarantine(state: &Path, path: &Path) -> io::Result<()> {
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

    match fs::rename(path, runfile::invalid_path(path)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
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
