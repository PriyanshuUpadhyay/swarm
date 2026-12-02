//! Verify a parked wake in Paperclip before asking the receiver to change its reservation.

use crate::{
    invalid, keychain, lock, needs,
    paperclip::{self, Client, DeploymentMode},
    read_json,
    runfile::{read_record, unix_secs},
    write_json,
};
use serde_json::{Value, json};
use std::{
    fmt,
    fs::{self, File},
    io::{self, BufRead, BufReader, Read},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const DIR: &str = "wake-resolutions";
const RUNS_LIMIT: usize = 200;
const MAX_LINE: u64 = 64 * 1024;
const LOOKUP_LIMIT: Duration = Duration::from_secs(2);
pub(crate) const WAKE_ORIGIN: &str = "wake_paperclip_api_url";
pub(crate) const WAKE_TRIGGER: &str = "wake_routine_trigger_id";

#[derive(Clone, Eq, PartialEq)]
pub(crate) struct Delivery {
    pub source: String,
    pub id: String,
}

impl Delivery {
    pub(crate) fn new(source: &str, id: &str) -> Option<Self> {
        (matches!(source, "linear" | "slack") && paperclip::path_id(id).is_ok()).then(|| Self {
            source: source.to_owned(),
            id: id.to_owned(),
        })
    }

    fn from_entry_id(id: &str) -> Option<Self> {
        let (source, delivery) = id.strip_suffix(":wake_unknown")?.split_once(':')?;
        Self::new(source, delivery)
    }

    #[cfg(feature = "receiver")]
    pub(crate) fn run_id(&self) -> String {
        format!("{}:{}", self.source, self.id)
    }

    #[cfg(feature = "receiver")]
    pub(crate) fn entry_id(&self) -> String {
        format!("{}:{}", self.run_id(), needs::WAKE_UNKNOWN)
    }

    fn path(&self, state: &Path) -> PathBuf {
        state
            .join(DIR)
            .join(format!("{}-{}.json", self.source, self.id))
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Choice {
    NoRun,
    RunStarted,
}

impl Choice {
    pub fn parse(name: &str) -> Option<Self> {
        match name {
            "no_run" => Some(Self::NoRun),
            "run_started" => Some(Self::RunStarted),
            _ => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::NoRun => "no_run",
            Self::RunStarted => "run_started",
        }
    }
}

pub enum Offer {
    None,
    NoRun,
    RunStarted {
        routine_run_id: String,
        issue_id: String,
    },
}

impl Offer {
    fn choice(&self) -> Option<Choice> {
        match self {
            Self::None => None,
            Self::NoRun => Some(Choice::NoRun),
            Self::RunStarted { .. } => Some(Choice::RunStarted),
        }
    }

    pub fn to_json(&self) -> Value {
        match self {
            Self::None => json!({"choice":"none", "reason":"Paperclip did not confirm this wake"}),
            Self::NoRun => json!({"choice":"no_run"}),
            Self::RunStarted {
                routine_run_id,
                issue_id,
            } => json!({
                "choice":"run_started", "routine_run_id":routine_run_id, "issue_id":issue_id,
            }),
        }
    }
}

#[derive(Debug)]
pub enum ResolveError {
    NotFound,
    Conflict,
    State(io::Error),
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("No open unknown wake matches this entry"),
            Self::Conflict => {
                f.write_str("Paperclip did not confirm this choice; the item stays parked")
            }
            Self::State(error) => write!(f, "{error}"),
        }
    }
}

impl std::error::Error for ResolveError {}

impl From<io::Error> for ResolveError {
    fn from(error: io::Error) -> Self {
        Self::State(error)
    }
}

pub fn offer(state: &Path, entry_id: &str) -> Result<Offer, ResolveError> {
    let delivery = Delivery::from_entry_id(entry_id).ok_or(ResolveError::NotFound)?;
    if !open_entry(state, entry_id)? {
        return Err(ResolveError::NotFound);
    }
    let Some(event) = current_wake(state, &delivery)? else {
        return Ok(Offer::None);
    };
    Ok(lookup(state, &delivery, &event).unwrap_or(Offer::None))
}

pub fn request(state: &Path, entry_id: &str, choice: Choice) -> Result<(), ResolveError> {
    let delivery = Delivery::from_entry_id(entry_id).ok_or(ResolveError::NotFound)?;
    let verified = offer(state, entry_id)?;
    if verified.choice() != Some(choice) {
        return Err(ResolveError::Conflict);
    }

    let _lock = needs::lock_state(state, Instant::now() + lock::STATE_LOCK_WAIT)?;
    if !open_entry(state, entry_id)? || current_wake(state, &delivery)?.is_none() {
        return Err(ResolveError::Conflict);
    }
    let path = delivery.path(state);
    if let Some(existing) = read_record(&path)? {
        return if existing["choice"] == choice.name() {
            Ok(())
        } else {
            Err(ResolveError::Conflict)
        };
    }
    let proof = verified.to_json();
    fs::create_dir_all(state.join(DIR))?;
    write_json(
        &path,
        &json!({
            "source": delivery.source,
            "delivery_id": delivery.id,
            "choice": choice.name(),
            "routine_run_id": proof["routine_run_id"],
            "issue_id": proof["issue_id"],
            "at_unix_secs": unix_secs(),
        }),
    )?;
    Ok(())
}

pub(crate) fn pending(state: &Path, id: &str) -> io::Result<bool> {
    let Some(delivery) = Delivery::from_entry_id(id) else {
        return Ok(false);
    };
    match fs::symlink_metadata(delivery.path(state)) {
        Ok(info) if info.is_file() => Ok(true),
        Ok(_) => Err(invalid("invalid wake resolution request")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

fn open_entry(state: &Path, id: &str) -> io::Result<bool> {
    Ok(needs::read_entries(state)?
        .into_iter()
        .any(|entry| entry.id == id && entry.kind == needs::WAKE_UNKNOWN && entry.is_open()))
}

fn current_wake(state: &Path, delivery: &Delivery) -> io::Result<Option<Value>> {
    let file = match File::open(state.join("events.jsonl")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut wake: Option<Value> = None;
    let mut unknown = false;
    loop {
        line.clear();
        let count = reader
            .by_ref()
            .take(MAX_LINE)
            .read_until(b'\n', &mut line)?;
        if count == 0 {
            break;
        }
        if line.last() != Some(&b'\n') {
            if reader.fill_buf()?.is_empty() {
                break;
            }
            return Err(invalid("event journal line exceeds its limit"));
        }
        let event: Value = serde_json::from_slice(&line).map_err(io::Error::other)?;
        if event["source"] != delivery.source || event["delivery_id"] != delivery.id {
            continue;
        }
        match event["result"].as_str() {
            Some("waking") if event["verified"] == true => {
                wake = Some(event);
                unknown = false;
            }
            Some("wake_unknown") if event["verified"] == true => unknown = wake.is_some(),
            Some("duplicate") => (),
            _ => {
                wake = None;
                unknown = false;
            }
        }
    }
    Ok(wake.filter(|_| unknown))
}

fn lookup(state: &Path, delivery: &Delivery, event: &Value) -> io::Result<Offer> {
    let deadline = Instant::now() + LOOKUP_LIMIT;
    let config = read_json(&state.join("receiver.json"))?;
    let Some(url) = config["paperclip_api_url"].as_str() else {
        return Ok(Offer::None);
    };
    let Some(trigger) = config["routine_trigger_id"].as_str() else {
        return Ok(Offer::None);
    };
    let Some(routine_id) = config["routine_id"].as_str() else {
        return Ok(Offer::None);
    };
    let Some(item) = event["item_key"].as_str() else {
        return Ok(Offer::None);
    };
    if event[WAKE_ORIGIN] != url || event[WAKE_TRIGGER] != trigger {
        return Ok(Offer::None);
    }
    let path = format!("/api/routines/{}", paperclip::path_id(routine_id)?);
    let key = match Client::deployment_mode(url, deadline)? {
        DeploymentMode::LocalTrusted => None,
        DeploymentMode::Authenticated => {
            let Some(key) = keychain::read("swarm-flow-read-key", deadline)? else {
                return Ok(Offer::None);
            };
            Some(key)
        }
    };
    let client = Client::new(url, key.as_deref(), None)?;
    let detail = client
        .request_until("GET", &path, None, &[], deadline)?
        .require_success()?;
    if detail["id"] != routine_id
        || !detail["triggers"].as_array().is_some_and(|triggers| {
            triggers
                .iter()
                .any(|candidate| candidate["publicId"] == trigger)
        })
    {
        return Ok(Offer::None);
    }
    let runs = client
        .request_until(
            "GET",
            &format!("{path}/runs?limit={RUNS_LIMIT}"),
            None,
            &[],
            deadline,
        )?
        .require_success()?;
    Ok(runs
        .as_array()
        .map_or(Offer::None, |rows| verified_offer(rows, delivery, item)))
}

fn verified_offer(rows: &[Value], delivery: &Delivery, item: &str) -> Offer {
    let mut same_item = false;
    let mut matched = None;
    for row in rows {
        let Some(payload) = row.get("triggerPayload") else {
            return Offer::None;
        };
        if payload.is_null() {
            continue;
        }
        if !payload.is_object() {
            return Offer::None;
        }
        if payload["source"] != delivery.source || payload["item_key"] != item {
            continue;
        }
        same_item = true;
        if row["idempotencyKey"] != delivery.id {
            continue;
        }
        let id = |field| {
            row[field]
                .as_str()
                .filter(|id| paperclip::path_id(id).is_ok())
        };
        let (Some(routine), Some(issue)) = (id("id"), id("linkedIssueId")) else {
            return Offer::None;
        };
        if matched.is_some() || row["status"] != "issue_created" {
            return Offer::None;
        }
        matched = Some(Offer::RunStarted {
            routine_run_id: routine.to_owned(),
            issue_id: issue.to_owned(),
        });
    }
    matched.unwrap_or(if !same_item && rows.len() < RUNS_LIMIT {
        Offer::NoRun
    } else {
        Offer::None
    })
}

#[cfg(feature = "receiver")]
pub(crate) struct Request {
    pub delivery: Delivery,
    pub offer: Offer,
    pub at: u64,
    pub path: PathBuf,
}

#[cfg(feature = "receiver")]
pub(crate) fn requests(state: &Path) -> io::Result<Vec<Request>> {
    let files = match fs::read_dir(state.join(DIR)) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut requests = Vec::new();
    for file in files {
        let file = file?;
        let path = file.path();
        if path.extension().is_none_or(|ext| ext != "json") || !file.file_type()?.is_file() {
            continue;
        }
        let Some(record) = read_record(&path)? else {
            continue;
        };
        let parse = || {
            let delivery =
                Delivery::new(record["source"].as_str()?, record["delivery_id"].as_str()?)?;
            if delivery.path(state) != path {
                return None;
            }
            let id = |name| {
                paperclip::path_id(record[name].as_str()?)
                    .ok()
                    .map(str::to_owned)
            };
            let offer = match Choice::parse(record["choice"].as_str()?)? {
                Choice::NoRun
                    if record["routine_run_id"].is_null() && record["issue_id"].is_null() =>
                {
                    Offer::NoRun
                }
                Choice::NoRun => return None,
                Choice::RunStarted => Offer::RunStarted {
                    routine_run_id: id("routine_run_id")?,
                    issue_id: id("issue_id")?,
                },
            };
            Some(Request {
                delivery,
                offer,
                at: record["at_unix_secs"].as_u64()?,
                path: path.clone(),
            })
        };
        requests.push(parse().ok_or_else(|| invalid("invalid wake resolution request"))?);
    }
    Ok(requests)
}
