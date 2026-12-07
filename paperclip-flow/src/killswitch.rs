use crate::{
    agent_user, group, invalid, lock, needs,
    paperclip::{self, Client, Response, path_id},
    runfile::{self, Config, LockedRun, RunFile, StopFlag, field, unix_secs},
};
use serde_json::{Value, json};
use std::{
    fmt, fs, io,
    path::Path,
    thread,
    time::{Duration, Instant},
};

const SETTLEMENT_WAIT: Duration = Duration::from_secs(15);

pub struct StopReport {
    pub groups_stopped: Vec<String>,
    pub not_proved: Vec<String>,
    pub pause: Pause,
}

impl StopReport {
    pub fn to_json(&self) -> Value {
        json!({
            "groups_stopped": self.groups_stopped,
            "not_proved": self.not_proved,
            "pause": self.pause.wire_name(),
        })
    }
}

macro_rules! pause_results {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        pub enum Pause {
            $($variant),+
        }

        impl Pause {
            pub const WIRE_NAMES: &'static [&'static str] = &[$($name),+];

            fn wire_name(&self) -> &'static str {
                match self {
                    $(Self::$variant => $name),+
                }
            }
        }
    };
}

pause_results! {
    NotSent => "not_sent",
    Paused => "paused",
    SentUnconfirmed => "sent_unconfirmed",
    Failed => "failed",
}

#[derive(Debug)]
pub enum TurnOnError {
    State(io::Error),
    Resume,
}

impl fmt::Display for TurnOnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::State(error) => write!(f, "{error}"),
            Self::Resume => f.write_str("Paperclip resume failed; the flow stays stopped"),
        }
    }
}

impl std::error::Error for TurnOnError {}

pub fn stop(state: &Path) -> io::Result<StopReport> {
    let _operation = operation_lock(state)?;
    match StopFlag::read(state) {
        Ok(Some(_)) => (),
        flag => StopFlag {
            at: unix_secs(),
            paused: flag.is_err(),
        }
        .write(state)?,
    }

    let groups = stop_groups(state);
    let pause = pause_company(state);
    let (groups_stopped, not_proved) = groups?;
    Ok(StopReport {
        groups_stopped,
        not_proved,
        pause: pause?,
    })
}

pub fn turn_on(state: &Path) -> Result<Option<&'static str>, TurnOnError> {
    let _operation = operation_lock(state).map_err(TurnOnError::State)?;
    if !runfile::is_stopped(state) {
        return Ok(None);
    }

    let notice = if matches!(StopFlag::read(state), Ok(Some(flag)) if !flag.paused) {
        None
    } else {
        resume_company(state)?
    };
    fs::remove_file(state.join(runfile::STOPPED_FILE)).map_err(TurnOnError::State)?;
    Ok(notice)
}

fn resume_company(state: &Path) -> Result<Option<&'static str>, TurnOnError> {
    let deadline = paperclip::admission_deadline();
    let company = match company(state, deadline).map_err(|_| TurnOnError::Resume)? {
        CompanyAccess::Ready(company) => company,
        CompanyAccess::NotConfigured => {
            return Ok(Some("Paperclip resume skipped: no company configured"));
        }
        CompanyAccess::MissingKey => return Err(TurnOnError::Resume),
    };

    if !company
        .set_status("active", deadline)
        .is_ok_and(|answer| company.confirms(&answer, "active"))
    {
        return Err(TurnOnError::Resume);
    }
    Ok(None)
}

#[derive(Debug)]
pub enum StopRunError {
    NotFound,
    NoOpenSourceClosure,
    NotProved,
    State(io::Error),
}

impl From<io::Error> for StopRunError {
    fn from(error: io::Error) -> Self {
        Self::State(error)
    }
}

pub fn stop_run(state: &Path, run_id: &str) -> Result<(), StopRunError> {
    let path = runfile::path(state, run_id).map_err(|_| StopRunError::NotFound)?;
    let guard = match LockedRun::acquire(path) {
        Ok(guard) => guard,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return Err(StopRunError::NotFound);
        }
        Err(error) => return Err(error.into()),
    };

    let run = working_run(state, &guard)?.ok_or(StopRunError::NotFound)?;
    match needs::answer_source_closed(
        state,
        run_id,
        || guard.claim_stop(state, run_id),
        |claimed| stop_group(state, &run, claimed),
    )? {
        None => Err(StopRunError::NoOpenSourceClosure),
        Some(false) => Err(StopRunError::NotProved),
        Some(true) => Ok(()),
    }
}

struct Company {
    client: Client,
    id: String,
    path: String,
}

impl Company {
    fn set_status(&self, status: &str, deadline: Instant) -> io::Result<Response> {
        self.client.request_until(
            "PATCH",
            &self.path,
            Some(&json!({"status": status})),
            &[],
            deadline,
        )
    }

    fn confirms(&self, response: &Response, status: &str) -> bool {
        (200..300).contains(&response.status)
            && response.body["id"] == self.id
            && response.body["status"] == status
    }
}

enum CompanyAccess {
    NotConfigured,
    MissingKey,
    Ready(Company),
}

fn company(state: &Path, deadline: Instant) -> io::Result<CompanyAccess> {
    // The pause needs only the address and the company, also before setup saves `project_id`.
    let Some((url, id)) = Config::read_company(state)? else {
        return Ok(CompanyAccess::NotConfigured);
    };
    let path = format!("/api/companies/{}", path_id(&id)?);
    let Some(client) = Client::for_mode(&url, crate::paperclip_auth::BOARD_KEY, deadline)? else {
        return Ok(CompanyAccess::MissingKey);
    };

    Ok(CompanyAccess::Ready(Company { client, id, path }))
}

fn pause_company(state: &Path) -> io::Result<Pause> {
    let deadline = paperclip::admission_deadline();

    let company = match company(state, deadline) {
        Ok(CompanyAccess::Ready(company)) => company,
        Ok(CompanyAccess::NotConfigured | CompanyAccess::MissingKey) => return Ok(Pause::NotSent),
        Err(error)
            if error
                .get_ref()
                .is_some_and(|cause| cause.is::<runfile::InvalidConfig>()) =>
        {
            return Err(error);
        }
        Err(_) => {
            mark_pause_intent(state)?;
            return Ok(Pause::Failed);
        }
    };

    let already_marked = mark_pause_intent(state)?;
    if already_marked
        && company
            .client
            .request_until("GET", &company.path, None, &[], deadline)
            .is_ok_and(|answer| company.confirms(&answer, "paused"))
    {
        return Ok(Pause::Paused);
    }

    match company.set_status("paused", deadline) {
        Ok(answer) if company.confirms(&answer, "paused") => Ok(Pause::Paused),
        Ok(answer) if !(200..300).contains(&answer.status) => Ok(Pause::Failed),
        Ok(_) | Err(_) => Ok(Pause::SentUnconfirmed),
    }
}

fn mark_pause_intent(state: &Path) -> io::Result<bool> {
    let mut flag = StopFlag::read(state)?.ok_or_else(|| invalid("Flow stop flag missing"))?;
    let already_marked = flag.paused;
    if !flag.paused {
        flag.paused = true;
        flag.write(state)?;
    }
    Ok(already_marked)
}

fn stop_groups(state: &Path) -> io::Result<(Vec<String>, Vec<String>)> {
    let mut paths = Vec::new();
    let mut first_error = None;
    for path in runfile::scan(state, false)? {
        match path {
            Ok(path) => paths.push(path),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    paths.sort_unstable();

    thread::scope(|scope| {
        let mut groups_stopped = Vec::new();
        let mut not_proved = Vec::new();
        let mut attempts = Vec::new();

        for path in paths {
            match thread::Builder::new().spawn_scoped(scope, move || {
                let deadline = Instant::now() + SETTLEMENT_WAIT;
                let (id, proved) = {
                    let guard = LockedRun::acquire(path.clone())?;
                    let Some(run) = working_run(state, &guard)? else {
                        return Ok(None);
                    };
                    let proved = stop_group(state, &run, guard.claim_stop(state, &run.run_id)?);
                    (run.run_id, proved)
                };

                let settled = wait_for_settlement(&path, deadline)?;
                Ok(Some((id, proved && settled)))
            }) {
                Ok(attempt) => attempts.push(attempt),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }

        for attempt in attempts {
            match attempt
                .join()
                .unwrap_or_else(|_| Err(io::Error::other("Flow stop thread failed")))
            {
                Ok(Some((id, true))) => groups_stopped.push(id),
                Ok(Some((id, false))) => not_proved.push(id),
                Ok(None) => (),
                Err(error) => {
                    first_error.get_or_insert(error);
                }
            }
        }
        first_error.map_or(Ok((groups_stopped, not_proved)), Err)
    })
}

fn operation_lock(state: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(state)?;
    lock::exclusive(
        &state.join("kill-switch.lock"),
        Instant::now() + lock::STATE_LOCK_WAIT,
    )
}

fn working_run(state: &Path, guard: &LockedRun) -> io::Result<Option<RunFile>> {
    if guard.settled()?.is_some() {
        return Ok(None);
    }
    let Some(record) = guard.active()? else {
        return Ok(None);
    };
    if !record[field::CMD_STARTED].is_u64() {
        return Ok(None);
    }
    Ok(guard.verified_active(state)?.map(|(run, _)| run))
}

/// Stop a run's processes: first every process of its box, as the agent user, because the owner
/// cannot signal those; then its group, which is empty once sudo has seen its command end, or
/// else holds a step of the owner's, such as the push.
fn stop_group(state: &Path, run: &RunFile, already_claimed: bool) -> bool {
    if group::leader_changed(run.pgid, run.leader_start_unix_secs) {
        return false;
    }

    (sweep_box(state, &run.run_id) && group::is_empty(run.pgid))
        || group::stop_verified(run.pgid, &run.group_members).unwrap_or(false)
        || (already_claimed && group::is_empty(run.pgid))
}

/// Stop the processes of a run's box through the agent side, and say whether none is left. A
/// missing run folder has none, but a folder that cannot be read is not missing; a sweep that
/// fails leaves the group stop to prove the run stopped.
pub fn sweep_box(state: &Path, run_id: &str) -> bool {
    let Ok(home) = runfile::home(state, run_id) else {
        return false;
    };

    if matches!(home.try_exists(), Ok(false)) {
        return true;
    }

    match agent_user::sweep(&home) {
        Ok(()) => true,
        Err(error) => {
            eprintln!(
                "flow: could not stop the processes of the box of run {run_id} ({})",
                error.kind()
            );
            false
        }
    }
}

fn wait_for_settlement(path: &Path, deadline: Instant) -> io::Result<bool> {
    loop {
        if runfile::read_settled(path)?.is_some() {
            return Ok(true);
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(false);
        }
        thread::sleep(remaining.min(Duration::from_millis(20)));
    }
}
