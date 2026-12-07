//! Ask-first requests: a Paperclip tool call that waits for the owner. flow-watchdog's sweep
//! lists them as Needs-you entries and declines one that waits past its deadline; serve answers
//! one from the page ([`state/runs.md`](../state/runs.md), "Ask-first requests").

use crate::{
    invalid,
    lock::STATE_LOCK_WAIT,
    needs::{self, ASK_FIRST, ASK_PREFIX, Entry},
    paperclip::{Client, READ_KEY, path_id},
    paperclip_auth::BOARD_KEY,
    runfile::Config,
};
use serde_json::{Value, json};
use std::{collections::HashSet, fmt, io, path::Path, time::Instant};

const TOOL_NAME_LIMIT: usize = 120;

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
    deadline_secs: u64,
}

fn scope(state: &Path) -> io::Result<Option<Scope>> {
    let config = match Config::read(state) {
        Ok(config) => config,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let (Some(url), Some(company)) = (config.paperclip_api_url, config.company_id) else {
        return Ok(None);
    };
    path_id(&company)?;
    Ok(Some(Scope {
        url,
        company,
        deadline_secs: config.ask_first_deadline_secs,
    }))
}

fn client(url: &str, service: &str, deadline: Instant) -> io::Result<Client> {
    Client::for_mode(url, service, deadline)?
        .ok_or_else(|| io::Error::other(format!("Keychain has no {service}")))
}

#[derive(Debug, Default, PartialEq)]
pub struct Sweep {
    pub added: usize,
    pub declined: usize,
    pub closed: usize,
}

/// One pass: list the pending requests of the Flow company, add an entry for each new one,
/// decline each one older than `ask_first_deadline_secs`, and close each open entry whose
/// request is no longer pending. With no company or Paperclip address it does nothing. The list
/// uses the read key (Decision 7 A, proofs P3), the decline the board key.
pub fn sweep(state: &Path, now: u64, deadline: Instant) -> io::Result<Sweep> {
    let Some(scope) = scope(state)? else {
        return Ok(Sweep::default());
    };
    let reader = client(&scope.url, READ_KEY, deadline)?;
    let list = reader
        .request_until("GET", &list_path(&scope.company), None, &[], deadline)?
        .require_success()?;
    let rows = list["actionRequests"]
        .as_array()
        .ok_or_else(|| invalid("invalid Paperclip ask-first list"))?;

    let mut report = Sweep::default();
    let mut pending = HashSet::new();
    let mut late = Vec::new();
    for row in rows {
        let request = &row["request"];
        let Some(id) = request["id"].as_str().filter(|id| path_id(id).is_ok()) else {
            continue;
        };
        let issue = request["issueId"]
            .as_str()
            .filter(|id| path_id(id).is_ok())
            .unwrap_or_default();
        let at = request["createdAt"]
            .as_str()
            .and_then(iso_unix_secs)
            .unwrap_or(now);
        let run_id = format!("{ASK_PREFIX}{id}");
        pending.insert(needs::entry_id(&run_id, ASK_FIRST));

        // The cause never holds the tool's arguments, which may hold secrets.
        let tool: String = row["toolName"]
            .as_str()
            .unwrap_or("a tool")
            .chars()
            .filter(|c| !c.is_control())
            .take(TOOL_NAME_LIMIT)
            .collect();
        let entry = Entry::new(
            issue,
            &run_id,
            ASK_FIRST,
            &format!("asks to run {tool}"),
            at,
        );
        if needs::upsert(state, entry)? {
            report.added += 1;
        }
        if now.saturating_sub(at) >= scope.deadline_secs {
            late.push(id.to_owned());
        }
    }

    // A request that left the pending list was answered in Paperclip or expired.
    for entry in needs::read_entries(state)? {
        if entry.kind == ASK_FIRST && entry.is_open() && !pending.contains(&entry.id) {
            close(state, &entry.id, None)?;
            report.closed += 1;
        }
    }

    if late.is_empty() {
        return Ok(report);
    }
    let minutes = scope.deadline_secs / 60;
    let reason = format!("swarm: no answer within {minutes} min");
    let board = client(&scope.url, BOARD_KEY, deadline)?;
    for id in late {
        let answer = board.request_until(
            "POST",
            &answer_path(&id, false),
            Some(&json!({"companyId": scope.company, "reason": reason})),
            &[],
            deadline,
        )?;
        // A request answered meanwhile leaves the list, and the next pass closes its entry.
        if (200..300).contains(&answer.status) {
            let entry = needs::entry_id(&format!("{ASK_PREFIX}{id}"), ASK_FIRST);
            close(
                state,
                &entry,
                Some(&format!("declined: no answer within {minutes} min")),
            )?;
            report.declined += 1;
        }
    }
    Ok(report)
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

/// The Unix time of an ISO 8601 UTC time such as `2026-12-08T10:00:00.000Z`.
fn iso_unix_secs(text: &str) -> Option<u64> {
    let number = |range: std::ops::Range<usize>| text.get(range)?.parse::<i64>().ok();
    let bytes = text.as_bytes();
    if bytes.len() < 20 || bytes[4] != b'-' || bytes[10] != b'T' || !text.ends_with('Z') {
        return None;
    }
    let (year, month, day) = (number(0..4)?, number(5..7)?, number(8..10)?);
    let (hour, minute, second) = (number(11..13)?, number(14..16)?, number(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }

    // Days from the civil date (Howard Hinnant's algorithm).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    u64::try_from(days * 86_400 + hour * 3600 + minute * 60 + second.min(60)).ok()
}

#[cfg(test)]
mod tests {
    #[test]
    fn iso_time_reads_as_unix_seconds() {
        assert_eq!(super::iso_unix_secs("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            super::iso_unix_secs("2026-12-08T10:00:05Z"),
            Some(1_796_724_005)
        );
        assert_eq!(super::iso_unix_secs("2026-12-08 10:00:05"), None);
    }
}
