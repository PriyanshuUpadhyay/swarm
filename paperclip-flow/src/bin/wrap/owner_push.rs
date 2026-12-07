//! flow-wrap's owner mode for a push that it held back (owner decisions m15 and m16):
//! flow-watchdog's approve-push runs the same fixed push, to the remote or to the owner's fork,
//! and refuse-push deletes the run's ref.

use super::{args::usage, boundary, git, places, publish, start_env};
use paperclip_flow::{
    cli,
    runfile::{self, Config, field},
};
use std::{
    env,
    path::{Path, PathBuf},
    process::ExitCode,
    time::{Duration, Instant},
};

/// The time limit of a push that the owner approved.
const OWNER_PUSH_LIMIT: Duration = Duration::from_secs(600);

/// The owner's answer to a push that flow-wrap held back, for flow-watchdog's approve-push and
/// refuse-push: `--state-dir DIR RUN_ID`.
pub(super) fn owner_push(
    approve: bool,
    args: impl Iterator<Item = std::ffi::OsString>,
    publish_env: &start_env::PublishEnv,
) -> ExitCode {
    let mut args = args.peekable();
    if args.peek().is_some_and(|arg| cli::is_help(arg)) {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }

    let parsed = (|| {
        if args.next()? != cli::STATE_DIR {
            return None;
        }
        let state = PathBuf::from(args.next()?);
        let run_id = args.next()?.into_string().ok()?;
        args.next().is_none().then_some((state, run_id))
    })();

    let Some((state, run_id)) = parsed else {
        eprintln!("{}", usage());
        return ExitCode::from(2);
    };

    match answer_push(approve, &state, &run_id, publish_env) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("flow-wrap: {error}");
            ExitCode::FAILURE
        }
    }
}

fn answer_push(
    approve: bool,
    state: &Path,
    run_id: &str,
    publish_env: &start_env::PublishEnv,
) -> Result<(), String> {
    let path = runfile::path(state, run_id).map_err(|error| error.to_string())?;
    let record = runfile::read_settled(&path)
        .map_err(|error| format!("the run record could not be read: {error}"))?
        .ok_or("the run has not settled")?;
    let text = |name: &str| record[name].as_str().map(str::to_owned);
    let work = text(field::WORKSPACE).ok_or("the run record names no work folder")?;

    let deadline = Instant::now() + OWNER_PUSH_LIMIT;
    if !approve {
        return git::delete_run_ref(Path::new(&work), run_id, deadline)
            .map_err(|error| error.to_string());
    }

    let api_url = text(field::API_URL).unwrap_or_default();
    let paperclip = boundary::port(&api_url).ok_or("the run record names no loopback Paperclip")?;
    let config = Config::read(state).map_err(|error| format!("config.json: {error}"))?;

    let start = boundary::Start {
        state,
        run_id,
        work: Path::new(&work),
        agent: None,
        limit_secs: OWNER_PUSH_LIMIT.as_secs(),
        paperclip_url: &api_url,
        proxy_url: None,
        publish_port: config.publish_loopback_port,
        publish_env,
        command: &[],
    };
    let places = places::places(&start).map_err(|(_, cause)| cause.to_owned())?;

    let tmp = env::temp_dir().join(format!("flow-push-{run_id}-{}", std::process::id()));
    let tmp = boundary::RunFolder::make(&tmp).map_err(|(_, cause)| cause.to_owned())?;
    let push = boundary::push_plan(
        &places,
        paperclip,
        config.publish_loopback_port,
        publish_env,
        tmp.path(),
    );
    let access = record[field::SETTLED][field::PUSH_ACCESS].as_bool();
    publish::approved(&push, state, run_id, access, deadline)
}
