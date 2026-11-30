use paperclip_flow::{
    group, needs,
    paperclip::{Client, path_id},
    runfile::{RunFile, unix_secs},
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
const USAGE: &str = "usage: flow-watchdog --state-dir DIR <run [--tick-secs N] | once | list | free ISSUE_ID --api-url URL --agent-id ID>";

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
    if args
        .peek()
        .is_some_and(|arg| arg == "--help" || arg == "-h")
    {
        println!("{USAGE}");
        return ExitCode::SUCCESS;
    }
    let Some((state, action)) = parse(args) else {
        eprintln!("{USAGE}");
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

fn parse(mut args: impl Iterator<Item = OsString>) -> Option<(PathBuf, Action)> {
    if args.next()? != "--state-dir" {
        return None;
    }
    let state = PathBuf::from(args.next()?);

    let action = match args.next()?.to_str()? {
        "run" => {
            let seconds = match args.next() {
                None => 15,
                Some(flag) if flag == "--tick-secs" => args.next()?.to_str()?.parse().ok()?,
                _ => return None,
            };

            if seconds == 0 {
                return None;
            }
            Action::Run(Duration::from_secs(seconds))
        }
        "once" => Action::Once,
        "list" => Action::List,
        "free" => {
            let issue = args.next()?.into_string().ok()?;
            let (mut api_url, mut agent) = (None, None);

            while let Some(flag) = args.next() {
                match flag.to_str()? {
                    "--api-url" if api_url.is_none() => {
                        api_url = Some(args.next()?.into_string().ok()?)
                    }
                    "--agent-id" if agent.is_none() => {
                        agent = Some(args.next()?.into_string().ok()?)
                    }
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
            if let Err(error) = once(state) {
                eprintln!("flow-watchdog: {error}");
            }
            thread::sleep(tick);
        },

        Action::Once => once(state),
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

            let key = match env::var("FLOW_BOARD_KEY") {
                Ok(value) if !value.is_empty() => Some(value),
                Ok(_) | Err(env::VarError::NotPresent) => None,
                Err(env::VarError::NotUnicode(_)) => {
                    return Err(io::Error::other("FLOW_BOARD_KEY is invalid"));
                }
            };
            Client::new(&api_url, key.as_deref(), None)?.free(&issue, &agent)
        }
    }
}

fn once(state: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(state.join("runs")) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    };

    let mut result = Ok(());
    for entry in entries {
        let outcome = (|| {
            let entry = entry?;
            let path = entry.path();

            if entry.file_type()?.is_file()
                && path
                    .extension()
                    .is_some_and(|extension| extension == "json")
            {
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
        Err(error) => return Err(error),
    };
    if path.file_stem().and_then(|name| name.to_str()) != Some(run.run_id.as_str()) {
        return Err(io::Error::other("flow run file ID does not match its name"));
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
    let reason = if leader_mismatch {
        UNPROVEN
    } else {
        match group::stop_verified(run.pgid, &run.group_members) {
            Ok(true) => trigger,
            Ok(false) => UNPROVEN,
            Err(_) => "watchdog could not stop the process group; processes may remain",
        }
    };

    if let Err(error) = needs::append(state, &run.issue_id, &run.run_id, reason) {
        eprintln!(
            "flow-watchdog: could not write needs-you entry ({})",
            error.kind()
        );
    }
    match fs::rename(path, path.with_extension("json.settled")) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}
