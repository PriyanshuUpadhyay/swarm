use crate::{
    group, invalid, keychain, lock, needs,
    paperclip::{self, Client, DeploymentMode, Response, path_id},
    runfile::{self, Config, LockedRun, RunFile, field, unix_secs},
    write_json,
};
use serde_json::{Value, json};
use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
    thread,
    time::{Duration, Instant},
};

const FLAG: &str = "stopped.json";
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
            "pause": match self.pause {
                Pause::NotSent => "not_sent",
                Pause::Paused => "paused",
                Pause::SentUnconfirmed => "sent_unconfirmed",
                Pause::Failed => "failed",
            },
        })
    }
}

pub enum Pause {
    NotSent,
    Paused,
    SentUnconfirmed,
    Failed,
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
    if !runfile::is_stopped(state) {
        write_json(
            &state.join(FLAG),
            &json!({"at_unix_secs": unix_secs(), "paperclip_paused": false}),
        )?;
    }

    let groups = stop_groups(state);
    let pause = pause_company(state);
    let mut report = groups?;
    report.pause = pause?;
    Ok(report)
}

pub fn turn_on(state: &Path) -> Result<(), TurnOnError> {
    let _operation = operation_lock(state).map_err(TurnOnError::State)?;
    if !runfile::is_stopped(state) {
        return Ok(());
    }

    let flag = state.join(FLAG);
    if !matches!(runfile::read_record(&flag), Ok(Some(value)) if value["paperclip_paused"] == false && value["at_unix_secs"].is_u64())
    {
        let deadline = paperclip::admission_deadline();
        let company = company(state, deadline)
            .ok()
            .flatten()
            .ok_or(TurnOnError::Resume)?;
        if !company
            .set_status("active", deadline)
            .is_ok_and(|answer| company.confirms(&answer, "active"))
        {
            return Err(TurnOnError::Resume);
        }
    }
    fs::remove_file(flag).map_err(TurnOnError::State)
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
    match needs::answer_source_closed(state, run_id, || claim_and_stop(state, &guard, &run))? {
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

fn company(state: &Path, deadline: Instant) -> io::Result<Option<Company>> {
    let config = match Config::read(state) {
        Ok(config) => config,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let (Some(url), Some(id)) = (config.paperclip_api_url, config.company_id) else {
        return Ok(None);
    };
    let path = format!("/api/companies/{}", path_id(&id)?);
    let key = match Client::deployment_mode(&url, deadline)? {
        DeploymentMode::LocalTrusted => None,
        DeploymentMode::Authenticated => {
            let Some(key) = keychain::read("swarm-flow-board-key", deadline)? else {
                return Ok(None);
            };
            Some(key)
        }
    };
    let client = Client::new(&url, key.as_deref(), None)?;
    Ok(Some(Company { client, id, path }))
}

fn pause_company(state: &Path) -> io::Result<Pause> {
    let deadline = paperclip::admission_deadline();
    let company = match company(state, deadline) {
        Ok(Some(company)) => company,
        Ok(None) => return Ok(Pause::NotSent),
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
    let path = state.join(FLAG);
    let mut flag: Value = runfile::read_record(&path)?
        .filter(|value| value["at_unix_secs"].is_u64())
        .ok_or_else(|| invalid("invalid Flow stop flag"))?;
    let already_marked = flag["paperclip_paused"] != false;
    if flag["paperclip_paused"] != true {
        flag["paperclip_paused"] = true.into();
        write_json(&path, &flag)?;
    }
    Ok(already_marked)
}

fn stop_groups(state: &Path) -> io::Result<StopReport> {
    let mut report = StopReport {
        groups_stopped: Vec::new(),
        not_proved: Vec::new(),
        pause: Pause::NotSent,
    };
    let mut attempts = Vec::new();
    let mut first_error = None;
    for path in active_paths(state)? {
        let attempt = (|| {
            let guard = LockedRun::acquire(path.clone())?;
            let Some(run) = working_run(state, &guard)? else {
                return Ok(None);
            };
            let proved = claim_and_stop(state, &guard, &run)?;
            Ok(Some((run.run_id, proved)))
        })();
        match attempt {
            Ok(Some((id, proved))) => attempts.push((path, id, proved)),
            Ok(None) => (),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }

    for (path, id, proved) in attempts {
        match wait_for_settlement(&path) {
            Ok(true) if proved => report.groups_stopped.push(id),
            Ok(_) => report.not_proved.push(id),
            Err(error) => {
                first_error.get_or_insert(error);
            }
        }
    }
    first_error.map_or(Ok(report), Err)
}

fn operation_lock(state: &Path) -> io::Result<fs::File> {
    fs::create_dir_all(state)?;
    lock::exclusive(
        &state.join("kill-switch.lock"),
        Instant::now() + lock::STATE_LOCK_WAIT,
    )
}

fn active_paths(state: &Path) -> io::Result<Vec<PathBuf>> {
    let entries = match fs::read_dir(runfile::dir(state)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut paths = Vec::new();
    for entry in entries {
        let entry = entry?;
        let path = entry.path();
        if runfile::is_active(&path) && entry.file_type()?.is_file() {
            paths.push(path);
        }
    }
    paths.sort_unstable();
    Ok(paths)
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

fn claim_and_stop(state: &Path, guard: &LockedRun, run: &RunFile) -> io::Result<bool> {
    let claimed = guard.stop_claimed(state, &run.run_id)?;
    if !claimed {
        let claims = state.join(runfile::STOP_CLAIMS_DIR);
        fs::create_dir_all(&claims)?;
        write_json(
            &claims.join(format!("{}.json", run.run_id)),
            &json!({"at_unix_secs": unix_secs()}),
        )?;
    }
    Ok(stop_group(run, claimed))
}

fn stop_group(run: &RunFile, already_claimed: bool) -> bool {
    let pgid = run.pgid;
    if group::process_start(pgid)
        .is_ok_and(|start| start.is_some_and(|start| start != run.leader_start_unix_secs))
    {
        return false;
    }
    group::stop_verified(pgid, &run.group_members).unwrap_or(false)
        || (already_claimed && group::members(pgid).is_ok_and(|members| members.is_empty()))
}

fn wait_for_settlement(path: &Path) -> io::Result<bool> {
    let deadline = Instant::now() + SETTLEMENT_WAIT;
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
