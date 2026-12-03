//! Verify a parked wake in Paperclip before asking the receiver to change its reservation.

use crate::{
    flow_event::{EVENTS_FILE, EventResult, Line, Source, read_line},
    invalid, lock, needs,
    paperclip::{self, Client, KeychainReadError},
    receiver_config::TriggerSettings,
    runfile::{read_record, unix_secs},
    write_json,
};
use serde_json::{Value, json};
#[cfg(feature = "receiver")]
use std::{collections::HashSet, ffi::OsString};
use std::{
    fmt,
    fs::{self, File},
    io::{self, BufReader},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

const DIR: &str = "wake-resolutions";
const RUNS_LIMIT: usize = 200;
const LOOKUP_LIMIT: Duration = Duration::from_secs(2);
pub(crate) const WAKE_ORIGIN: &str = "wake_paperclip_api_url";
pub(crate) const WAKE_TRIGGER: &str = "wake_routine_trigger_id";

#[derive(Clone, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct Delivery {
    pub source: Source,
    pub id: String,
}

impl Delivery {
    fn new(source: &str, id: &str) -> Option<Self> {
        Some(Self {
            source: Source::try_from(source).ok()?,
            id: paperclip::path_id(id).ok()?.to_owned(),
        })
    }

    fn from_entry_id(id: &str) -> Option<Self> {
        let (source, delivery) = needs::entry_run_id(id, needs::WAKE_UNKNOWN)?.split_once(':')?;
        Self::new(source, delivery)
    }

    pub(crate) fn run_id(&self) -> String {
        format!("{}:{}", self.source.name(), self.id)
    }

    pub(crate) fn entry_id(&self) -> String {
        needs::entry_id(&self.run_id(), needs::WAKE_UNKNOWN)
    }

    fn path(&self, state: &Path) -> PathBuf {
        state
            .join(DIR)
            .join(format!("{}-{}.json", self.source.name(), self.id))
    }
}

pub fn request_delivery(
    state: &Path,
    source: &str,
    id: &str,
    choice: Choice,
) -> Result<(), ResolveError> {
    let delivery = Delivery::new(source, id).ok_or(ResolveError::NotFound)?;
    request_for(state, &delivery, choice)
}

macro_rules! choices {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, PartialEq)]
        pub enum Choice {
            $($variant),+
        }

        impl Choice {
            pub const WIRE_NAMES: &'static [&'static str] = &[$($name),+];

            pub fn from_wire(word: &str) -> Option<Self> {
                match word {
                    $($name => Some(Self::$variant),)+
                    _ => None,
                }
            }

            fn name(self) -> &'static str {
                match self {
                    $(Self::$variant => $name),+
                }
            }
        }
    };
}

choices! {
    NoRun => "no_run",
    RunStarted => "run_started",
}

impl Choice {
    pub fn from_cli(word: &str) -> Option<Self> {
        if word.contains('_') {
            return None;
        }
        Self::from_wire(&word.replace('-', "_"))
    }
}

pub enum Offer {
    None(&'static str),
    Verified(Verified),
}

pub enum Verified {
    NoRun,
    RunStarted {
        routine_run_id: String,
        issue_id: String,
    },
}

impl Verified {
    fn choice(&self) -> Choice {
        match self {
            Self::NoRun => Choice::NoRun,
            Self::RunStarted { .. } => Choice::RunStarted,
        }
    }

    fn to_json(&self) -> Value {
        match self {
            Self::NoRun => json!({"choice":self.choice().name()}),
            Self::RunStarted {
                routine_run_id,
                issue_id,
            } => json!({
                "choice":self.choice().name(), "routine_run_id":routine_run_id, "issue_id":issue_id,
            }),
        }
    }
}

impl Offer {
    pub fn to_json(&self) -> Value {
        match self {
            Self::None(reason) => json!({"choice":"none", "reason":reason}),
            Self::Verified(verified) => verified.to_json(),
        }
    }
}

#[derive(Debug)]
pub enum ResolveError {
    NotFound,
    ChoiceNotOffered,
    WakeChanged,
    RequestPending,
    State(io::Error),
}

impl fmt::Display for ResolveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("No open unknown wake matches this entry"),
            Self::ChoiceNotOffered => {
                f.write_str("Paperclip no longer offers this choice. This item stays parked.")
            }
            Self::WakeChanged => f.write_str("The saved wake changed. No resolution was sent."),
            Self::RequestPending => {
                f.write_str("A different resolution request is already pending.")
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
    offer_for(state, &delivery, entry_id)
}

fn offer_for(state: &Path, delivery: &Delivery, entry_id: &str) -> Result<Offer, ResolveError> {
    if !needs::has_wake_entry(state, entry_id, needs::Entry::is_open)? {
        return Err(ResolveError::NotFound);
    }

    let Some(event) = current_wake(state, delivery)? else {
        return Ok(Offer::None("No current saved wake matches this entry"));
    };
    Ok(lookup(state, delivery, &event).unwrap_or_else(|error| {
        Offer::None(match error.kind() {
            io::ErrorKind::TimedOut => "The Paperclip check timed out",
            _ if error
                .get_ref()
                .is_some_and(|cause| cause.is::<KeychainReadError>()) =>
            {
                "The Paperclip read key is unreadable"
            }
            io::ErrorKind::ConnectionRefused => "Paperclip could not be reached",
            io::ErrorKind::InvalidData => "Receiver configuration or Paperclip data is invalid",
            _ => "Could not check this wake with Paperclip",
        })
    }))
}

pub fn request(state: &Path, entry_id: &str, choice: Choice) -> Result<(), ResolveError> {
    let delivery = Delivery::from_entry_id(entry_id).ok_or(ResolveError::NotFound)?;
    request_for(state, &delivery, choice)
}

fn request_for(state: &Path, delivery: &Delivery, choice: Choice) -> Result<(), ResolveError> {
    let entry_id = delivery.entry_id();
    let Offer::Verified(verified) = offer_for(state, delivery, &entry_id)? else {
        return Err(ResolveError::ChoiceNotOffered);
    };
    if verified.choice() != choice {
        return Err(ResolveError::ChoiceNotOffered);
    }

    let _lock = needs::lock_state(state, Instant::now() + lock::STATE_LOCK_WAIT)?;
    if !needs::has_wake_entry(state, &entry_id, needs::Entry::is_open)?
        || current_wake(state, delivery)?.is_none()
    {
        return Err(ResolveError::WakeChanged);
    }

    let path = delivery.path(state);
    if let Some(existing) = read_record(&path)? {
        return if existing["choice"] == choice.name() {
            Ok(())
        } else {
            Err(ResolveError::RequestPending)
        };
    }

    let proof = verified.to_json();
    fs::create_dir_all(state.join(DIR))?;
    write_json(
        &path,
        &json!({
            "source": delivery.source.name(),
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

fn current_wake(state: &Path, delivery: &Delivery) -> io::Result<Option<Value>> {
    let file = match File::open(state.join(EVENTS_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut reader = BufReader::new(file);
    let mut line = Vec::new();
    let mut wake: Option<Value> = None;
    let mut unknown = false;

    while matches!(read_line(&mut reader, &mut line)?, Line::Complete) {
        let event: Value = serde_json::from_slice(&line).map_err(io::Error::other)?;
        if event["source"] != delivery.source.name() || event["delivery_id"] != delivery.id {
            continue;
        }

        let verified = event["verified"] == true;
        match event["result"].as_str().and_then(EventResult::parse) {
            Some(EventResult::Waking) if verified => {
                wake = Some(event);
                unknown = false;
            }
            Some(EventResult::WakeUnknown) if verified => unknown = wake.is_some(),
            Some(EventResult::Duplicate) => (),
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
    let Some(config) = TriggerSettings::load(state)? else {
        return Ok(Offer::None("Receiver configuration is missing"));
    };
    let Some(routine_id) = config.routine_id.as_deref() else {
        return Ok(Offer::None(
            "No Paperclip routine is configured for Resolve",
        ));
    };
    let Some(item) = event["item_key"].as_str() else {
        return Ok(Offer::None("The saved wake has no item ID"));
    };

    let url = &config.paperclip_api_url;
    let trigger = &config.routine_trigger_id;
    if event[WAKE_ORIGIN] != *url || event[WAKE_TRIGGER] != *trigger {
        return Ok(Offer::None(
            "The saved wake does not match the configured origin and trigger",
        ));
    }

    let path = format!("/api/routines/{}", paperclip::path_id(routine_id)?);
    let Some(client) = Client::for_mode(url, "swarm-flow-read-key", deadline)? else {
        return Ok(Offer::None(
            "The Paperclip read key is missing from Keychain",
        ));
    };
    let detail = client
        .request_until("GET", &path, None, &[], deadline)?
        .require_success()?;

    if detail["id"] != routine_id
        || !detail["triggers"].as_array().is_some_and(|triggers| {
            triggers
                .iter()
                .any(|candidate| candidate["publicId"] == *trigger)
        })
    {
        return Ok(Offer::None(
            "Paperclip did not confirm the configured routine and trigger",
        ));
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
    Ok(runs.as_array().map_or(
        Offer::None("Paperclip returned an invalid routine run list"),
        |rows| verified_offer(rows, delivery, item),
    ))
}

fn verified_offer(rows: &[Value], delivery: &Delivery, item: &str) -> Offer {
    // Paperclip's run row wire fields are pinned by Track F's scratch probe, item (e).
    let mut same_item = false;
    let mut matched = None;

    for row in rows {
        let Some(payload) = row.get("triggerPayload") else {
            return Offer::None("A Paperclip run row has no trigger payload field");
        };
        if payload.is_null() {
            continue;
        }
        if !payload.is_object() {
            return Offer::None("A Paperclip run row has an invalid trigger payload");
        }
        if payload["source"] != delivery.source.name() || payload["item_key"] != item {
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
            return Offer::None("The matching Paperclip run has no valid run and issue IDs");
        };
        if matched.is_some() {
            return Offer::None("More than one Paperclip run matches this wake");
        }

        matched = Some(Offer::Verified(Verified::RunStarted {
            routine_run_id: routine.to_owned(),
            issue_id: issue.to_owned(),
        }));
    }

    if let Some(offer) = matched {
        offer
    } else if same_item {
        Offer::None("Paperclip has run history for this item but no match for this delivery")
    } else if rows.len() >= RUNS_LIMIT {
        Offer::None("The Paperclip run list reached its limit without a match")
    } else {
        Offer::Verified(Verified::NoRun)
    }
}

#[cfg(feature = "receiver")]
pub(crate) struct Request {
    pub delivery: Delivery,
    pub offer: Verified,
    pub at: u64,
    pub path: PathBuf,
}

#[cfg(feature = "receiver")]
pub(crate) fn requests(
    state: &Path,
    deferred_rejections: &mut HashSet<OsString>,
) -> io::Result<Vec<Request>> {
    let files = match fs::read_dir(state.join(DIR)) {
        Ok(files) => files,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error),
    };
    let mut requests = Vec::new();

    for file in files {
        let file = file?;
        let name = file.file_name();
        if deferred_rejections.contains(&name) {
            continue;
        }

        let path = file.path();
        if path.extension().is_none_or(|ext| ext != "json") || !file.file_type()?.is_file() {
            continue;
        }

        let request = match read_record(&path) {
            Ok(Some(record)) => parse_request(state, path.clone(), &record),
            Ok(None) => continue,
            Err(error) if error.kind() == io::ErrorKind::InvalidData => None,
            Err(error) => return Err(error),
        };

        if let Some(request) = request {
            requests.push(request);
        } else {
            let rejected = state.join(DIR).join("rejected");
            match fs::create_dir_all(&rejected)
                .and_then(|()| fs::rename(path, rejected.join(&name)))
            {
                Ok(()) => eprintln!("flow-receiver: rejected an invalid wake resolution request"),
                Err(error) => {
                    eprintln!(
                        "flow-receiver: could not reject an invalid wake resolution request ({})",
                        error.kind()
                    );
                    deferred_rejections.insert(name);
                }
            }
        }
    }
    Ok(requests)
}

#[cfg(feature = "receiver")]
fn parse_request(state: &Path, path: PathBuf, record: &Value) -> Option<Request> {
    let delivery = Delivery::new(record["source"].as_str()?, record["delivery_id"].as_str()?)?;
    if delivery.path(state) != path {
        return None;
    }

    let id = |name| {
        paperclip::path_id(record[name].as_str()?)
            .ok()
            .map(str::to_owned)
    };
    let offer = match Choice::from_wire(record["choice"].as_str()?)? {
        Choice::NoRun if record["routine_run_id"].is_null() && record["issue_id"].is_null() => {
            Verified::NoRun
        }
        Choice::NoRun => return None,
        Choice::RunStarted => Verified::RunStarted {
            routine_run_id: id("routine_run_id")?,
            issue_id: id("issue_id")?,
        },
    };

    Some(Request {
        delivery,
        offer,
        at: record["at_unix_secs"].as_u64()?,
        path,
    })
}
