//! Ask-first requests: a Paperclip tool call that waits for the owner. flow-watchdog's sweep
//! lists the Flow project's requests as Needs-you entries and declines one that waits past its
//! deadline; serve answers one from the page ([`state/owner-actions.md`](../state/owner-actions.md)).

use crate::{
    invalid,
    lock::STATE_LOCK_WAIT,
    needs::{self, ASK_FIRST, ASK_PREFIX, Entry},
    paperclip::{Client, READ_KEY, path_id},
    paperclip_auth::BOARD_KEY,
    runfile::{Config, iso_unix_secs},
    time_left,
};
use serde_json::{Value, json};
use std::{
    collections::{HashMap, HashSet},
    fmt, io,
    path::Path,
    time::Instant,
};

const TOOL_NAME_LIMIT: usize = 120;
/// New requests that one pass checks and adds, and late requests that it declines; the rest wait
/// for the next pass, so a flood of requests costs a bounded number of calls per tick.
const PASS_LIMIT: usize = 20;
/// A late request whose decline failed this many times is left to the owner.
const DECLINE_TRIES: u32 = 3;
/// A new request whose issue read failed this many times waits READ_REST_SECS before each next
/// read, so such requests cannot fill every pass.
const READ_TRIES: u32 = 3;
const READ_REST_SECS: u64 = 3600;

/// What flow-watchdog's sweeps keep between passes, until it restarts. Each map keeps only
/// requests that are still pending.
#[derive(Default)]
pub struct Memory {
    /// Failed declines by request ID: one stderr line at the first, none after DECLINE_TRIES.
    declines: HashMap<String, u32>,
    /// Failed issue reads of new requests by request ID.
    reads: HashMap<String, Reads>,
    /// Requests whose issue is outside the Flow project; they are not read again.
    not_flow: HashSet<String>,
}

#[derive(Default)]
struct Reads {
    tries: u32,
    /// The request is not read before this time.
    next_unix_secs: u64,
}

fn list_path(company: &str) -> String {
    format!("/api/companies/{company}/tools/action-requests?status=pending")
}

fn answer_path(request: &str, approve: bool) -> String {
    let verb = if approve { "approve" } else { "decline" };
    format!("/api/tool-gateway/action-requests/{request}/{verb}")
}

struct Scope {
    url: String,
    company: String,
    project: String,
    deadline_secs: io::Result<u64>,
}

fn scope(state: &Path) -> io::Result<Option<Scope>> {
    let config = match Config::read(state) {
        Ok(config) => config,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let deadline_secs = config.ask_first_deadline_secs();

    let (Some(url), Some(company)) = (config.paperclip_api_url, config.company_id) else {
        return Ok(None);
    };
    path_id(&company)?;
    Ok(Some(Scope {
        url,
        company,
        project: config.project_id,
        deadline_secs,
    }))
}

fn client(url: &str, service: &str, deadline: Instant) -> io::Result<Client> {
    Client::for_mode(url, service, deadline)?
        .ok_or_else(|| io::Error::other(format!("Keychain has no {service}")))
}

/// One row of Paperclip's pending list.
struct Pending {
    id: String,
    entry_id: String,
    issue: Option<String>,
    created: Option<u64>,
    tool: String,
}

impl Pending {
    fn read(row: &Value) -> Option<Self> {
        let request = &row["request"];
        let id = request["id"].as_str().filter(|id| path_id(id).is_ok())?;
        let issue = request["issueId"].as_str().filter(|id| path_id(id).is_ok());
        // The cause never holds the tool's arguments, which may hold secrets.
        let tool = row["toolName"].as_str().unwrap_or("a tool").chars();

        Some(Self {
            id: id.to_owned(),
            entry_id: needs::entry_id(&format!("{ASK_PREFIX}{id}"), ASK_FIRST),
            issue: issue.map(str::to_owned),
            created: request["createdAt"].as_str().and_then(iso_unix_secs),
            tool: tool
                .filter(|c| !c.is_control())
                .take(TOOL_NAME_LIMIT)
                .collect(),
        })
    }
}

/// One pass: list the pending requests of the Flow company, add an entry for each new one on an
/// issue of the Flow project, decline each Flow request older than `ask_first_deadline_secs`,
/// and close each open entry whose request is no longer pending. With no company or Paperclip
/// address it does nothing. The list and the issue reads use the read key (Decision 7 A, proofs
/// P3), the decline the board key.
pub fn sweep(state: &Path, now: u64, deadline: Instant, memory: &mut Memory) -> io::Result<()> {
    let Some(Scope {
        url,
        company,
        project,
        deadline_secs,
    }) = scope(state)?
    else {
        return Ok(());
    };
    let deadline_secs = deadline_secs?;

    let reader = client(&url, READ_KEY, deadline)?;

    // Paperclip answers every pending request of the company at once, with no page or limit
    // (listActionRequests), so a request that is not in the list is no longer pending.
    let list = reader
        .request_until("GET", &list_path(&company), None, &[], deadline)?
        .require_success()?;
    let pending: Vec<Pending> = list["actionRequests"]
        .as_array()
        .ok_or_else(|| invalid("invalid Paperclip ask-first list"))?
        .iter()
        .filter_map(Pending::read)
        .collect();

    let still: HashSet<&str> = pending.iter().map(|request| request.id.as_str()).collect();
    memory.declines.retain(|id, _| still.contains(id.as_str()));
    memory.reads.retain(|id, _| still.contains(id.as_str()));
    memory.not_flow.retain(|id| still.contains(id.as_str()));

    let entries = needs::read_entries(state)?;
    let known: HashMap<&str, &Entry> = entries
        .iter()
        .filter(|entry| entry.kind == ASK_FIRST)
        .map(|entry| (entry.id.as_str(), entry))
        .collect();
    // An unreadable createdAt counts from the time Flow first saw the request.
    let created = |request: &Pending| {
        let seen = known
            .get(request.entry_id.as_str())
            .map(|entry| entry.at_unix_secs);
        request.created.or(seen).unwrap_or(now)
    };

    let new: Vec<&Pending> = pending
        .iter()
        .filter(|request| {
            !known.contains_key(request.entry_id.as_str())
                && !memory.not_flow.contains(&request.id)
                && memory
                    .reads
                    .get(&request.id)
                    .is_none_or(|reads| reads.next_unix_secs <= now)
        })
        .take(PASS_LIMIT)
        .collect();

    let mut checked = Vec::new();
    for request in new {
        // A read that the spent deadline stops before it is sent says nothing about the issue.
        if time_left(deadline).is_err() {
            break;
        }

        let Some(flow) = in_flow(&reader, &project, request, deadline) else {
            failed_read(memory, &request.id, now);
            continue;
        };
        memory.reads.remove(&request.id);
        if flow {
            checked.push(request);
        } else {
            memory.not_flow.insert(request.id.clone());
        }
    }

    let added: Vec<Entry> = checked
        .into_iter()
        .map(|request| {
            let cause = format!("asks to run {}", request.tool);
            let run_id = format!("{ASK_PREFIX}{}", request.id);
            Entry::new(
                request.issue.as_deref().unwrap_or_default(),
                &run_id,
                ASK_FIRST,
                &cause,
                created(request),
            )
        })
        .collect();

    let flow: HashSet<String> = known
        .keys()
        .map(|id| (*id).to_owned())
        .chain(added.iter().map(|entry| entry.id.clone()))
        .collect();
    needs::upsert_all(state, added, Instant::now() + STATE_LOCK_WAIT)?;

    // A request that left the pending list was answered in Paperclip or expired.
    let listed: HashSet<&str> = pending
        .iter()
        .map(|request| request.entry_id.as_str())
        .collect();
    for entry in known.values() {
        if entry.is_open() && !listed.contains(entry.id.as_str()) {
            close(state, &entry.id, None)?;
        }
    }

    let late: Vec<&Pending> = pending
        .iter()
        .filter(|request| flow.contains(&request.entry_id))
        .filter(|request| now.saturating_sub(created(request)) >= deadline_secs)
        .filter(|request| {
            memory
                .declines
                .get(&request.id)
                .is_none_or(|tries| *tries < DECLINE_TRIES)
        })
        .take(PASS_LIMIT)
        .collect();
    if late.is_empty() {
        return Ok(());
    }

    let minutes = deadline_secs / 60;
    let reason = format!("swarm: no answer within {minutes} min");
    let board = client(&url, BOARD_KEY, deadline)?;
    for request in late {
        let body = json!({"companyId": company, "reason": reason});
        let answer = board.request_until(
            "POST",
            &answer_path(&request.id, false),
            Some(&body),
            &[],
            deadline,
        );

        // A request answered meanwhile leaves the list, and the next pass closes its entry.
        match answer {
            Ok(answer) if (200..300).contains(&answer.status) => {
                let cause = format!("declined: no answer within {minutes} min");
                close(state, &request.entry_id, Some(&cause))?;
            }

            failed => {
                let tries = memory.declines.entry(request.id.clone()).or_default();
                *tries += 1;

                if *tries == 1 {
                    let why = failed.map_or_else(
                        |error| error.to_string(),
                        |answer| format!("HTTP {}", answer.status),
                    );
                    eprintln!(
                        "flow-watchdog: the late decline of ask-first request {} failed ({why})",
                        request.id
                    );
                }
            }
        }
    }
    Ok(())
}

/// Count a failed issue read of request `id`; from READ_TRIES on, the next read waits
/// READ_REST_SECS, with one stderr line at the first wait.
fn failed_read(memory: &mut Memory, id: &str, now: u64) {
    let reads = memory.reads.entry(id.to_owned()).or_default();
    reads.tries += 1;
    if reads.tries < READ_TRIES {
        return;
    }

    reads.next_unix_secs = now + READ_REST_SECS;
    if reads.tries == READ_TRIES {
        eprintln!(
            "flow-watchdog: Paperclip did not return the issue of ask-first request {id} {READ_TRIES} times; it is read again once an hour"
        );
    }
}

/// Whether `request` is on an issue of the Flow project; `None` when Paperclip does not return
/// the issue. A request with no issue is not Flow's.
fn in_flow(reader: &Client, project: &str, request: &Pending, deadline: Instant) -> Option<bool> {
    let Some(issue) = &request.issue else {
        return Some(false);
    };
    let found = reader.read_issue_until(issue, deadline).ok()?;
    Some(found["projectId"] == project)
}

fn close(state: &Path, id: &str, cause: Option<&str>) -> io::Result<()> {
    needs::update_open(state, id, Instant::now() + STATE_LOCK_WAIT, |entry, _| {
        if let Some(cause) = cause {
            entry.cause = cause.to_owned();
        }
        entry.handled_unix_secs = Some(crate::runfile::unix_secs());
        true
    })
    .map(drop)
}

#[derive(Debug)]
pub enum AskError {
    NotFound,
    /// Paperclip no longer holds the request as pending.
    NotPending,
    Paperclip(String),
    State(io::Error),
}

impl fmt::Display for AskError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("no open ask-first request has this ID"),
            Self::NotPending => f.write_str("Paperclip no longer holds this request"),
            Self::Paperclip(message) => f.write_str(message),
            Self::State(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for AskError {}

/// The owner's answer to the ask-first entry `entry_id`, with the board key. A 2xx closes the
/// entry; Paperclip's 409 means the request is no longer pending.
pub fn answer(
    state: &Path,
    entry_id: &str,
    approve: bool,
    deadline: Instant,
) -> Result<(), AskError> {
    let entries = needs::read_entries(state).map_err(AskError::State)?;
    let entry = entries
        .iter()
        .find(|entry| entry.id == entry_id && entry.kind == ASK_FIRST && entry.is_open())
        .ok_or(AskError::NotFound)?;

    let request = entry
        .run_id
        .strip_prefix(ASK_PREFIX)
        .filter(|id| path_id(id).is_ok())
        .ok_or(AskError::NotFound)?;

    let scope = scope(state)
        .map_err(AskError::State)?
        .ok_or_else(|| AskError::Paperclip("Paperclip is not set up in config.json".into()))?;

    let board = client(&scope.url, BOARD_KEY, deadline)
        .map_err(|error| AskError::Paperclip(format!("Paperclip cannot be reached: {error}")))?;
    let mut body = json!({"companyId": scope.company});
    if approve {
        body["rememberAction"] = Value::Bool(false);
    }

    let reply = board
        .request_until(
            "POST",
            &answer_path(request, approve),
            Some(&body),
            &[],
            deadline,
        )
        .map_err(|_| AskError::Paperclip("Paperclip did not answer".into()))?;

    match reply.status {
        200..300 => close(state, entry_id, None).map_err(AskError::State),
        409 => Err(AskError::NotPending),
        status => Err(AskError::Paperclip(format!(
            "Paperclip refused the answer (HTTP {status})"
        ))),
    }
}
