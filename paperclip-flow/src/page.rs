//! Allowlisted version-1 view of the local Flow state for `swarm serve`.

use crate::{invalid, needs, read_json, runfile};
use serde_json::{Value, json};
use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    fs::{self, File},
    io::{self, BufRead, BufReader},
    mem::MaybeUninit,
    path::Path,
};

const EVENT_LIMIT: usize = 20;

#[derive(Clone, Copy)]
pub struct Clock {
    pub now_unix_secs: u64,
    pub day_start_unix_secs: u64,
}

impl Clock {
    pub fn now() -> io::Result<Self> {
        let now_unix_secs = runfile::unix_secs();
        let now =
            libc::time_t::try_from(now_unix_secs).map_err(|_| invalid("invalid Flow clock"))?;
        let mut local = MaybeUninit::<libc::tm>::uninit();
        // SAFETY: both pointers are live, and localtime_r initializes local on success.
        let mut local = unsafe {
            if libc::localtime_r(&now, local.as_mut_ptr()).is_null() {
                return Err(io::Error::last_os_error());
            }
            local.assume_init()
        };
        local.tm_hour = 0;
        local.tm_min = 0;
        local.tm_sec = 0;
        // Midnight may be on the other side of a daylight-saving change from now.
        local.tm_isdst = -1;
        // SAFETY: local is an initialized tm and remains valid for mktime to read and update.
        let midnight = unsafe { libc::mktime(&mut local) };
        let day_start_unix_secs =
            u64::try_from(midnight).map_err(|_| invalid("invalid Flow day start"))?;
        Ok(Self {
            now_unix_secs,
            day_start_unix_secs,
        })
    }
}

pub fn snapshot(state: &Path, clock: Clock) -> Value {
    let mut unavailable = Vec::new();
    let config = section("config", read_config(state), &mut unavailable).flatten();
    let stopped = section(
        "stopped",
        optional_json(&state.join("stopped.json")).and_then(|record| {
            record
                .map(|v| required(&v, "at_unix_secs", Value::as_u64))
                .transpose()
        }),
        &mut unavailable,
    )
    .flatten();
    let mut needs = section("needs", needs::read_entries(state), &mut unavailable);
    if let Some(needs) = &mut needs {
        needs.sort_by(|a, b| {
            b.at_unix_secs
                .cmp(&a.at_unix_secs)
                .then_with(|| a.id.cmp(&b.id))
        });
    }
    let open_runs: HashSet<&str> = needs
        .iter()
        .flatten()
        .filter(|entry| entry.handled_unix_secs.is_none() && entry.newer_run_id.is_none())
        .map(|entry| entry.run_id.as_str())
        .collect();
    let runs = section("runs", run_ids(state), &mut unavailable).map(|ids| {
        read_runs(
            state,
            ids,
            clock.day_start_unix_secs,
            &open_runs,
            config.as_ref(),
            &mut unavailable,
        )
    });
    let watchdog = section(
        "watchdog",
        read_watchdog(
            state,
            clock.now_unix_secs,
            runs.as_ref().map(|runs| runs.active),
        ),
        &mut unavailable,
    );
    let sources = section("sources", read_sources(state), &mut unavailable);
    let event_read = section("events", read_events(state, stopped), &mut unavailable);
    let ignored_while_stopped = event_read.as_ref().map_or(0, |read| read.ignored);
    json!({
        "version": 1,
        "now_unix_secs": clock.now_unix_secs,
        "day_start_unix_secs": clock.day_start_unix_secs,
        "config": config.as_ref().map(Config::view),
        "stopped": stopped.map(|at| json!({"at_unix_secs": at})),
        "ignored_while_stopped": ignored_while_stopped,
        "watchdog": watchdog,
        "sources": sources,
        "runs": runs.map_or_else(Vec::new, |runs| runs.rows),
        "needs": needs.map(|needs| needs.iter().map(need_view).collect::<Vec<_>>()),
        "events": event_read.map(|read| read.rows),
        "unavailable": unavailable,
    })
}

fn section<T>(name: &str, result: io::Result<T>, unavailable: &mut Vec<String>) -> Option<T> {
    match result {
        Ok(part) => Some(part),
        Err(_) => {
            unavailable.push(name.to_owned());
            None
        }
    }
}

fn optional_json(path: &Path) -> io::Result<Option<Value>> {
    match read_json(path) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn required<'a, T>(
    record: &'a Value,
    key: &str,
    parse: impl FnOnce(&'a Value) -> Option<T>,
) -> io::Result<T> {
    record.get(key).and_then(parse).ok_or_else(invalid_field)
}

fn nullable<'a, T>(
    record: &'a Value,
    key: &str,
    parse: impl FnOnce(&'a Value) -> Option<T>,
) -> io::Result<Option<T>> {
    record
        .get(key)
        .filter(|value| !value.is_null())
        .map(|value| parse(value).ok_or_else(invalid_field))
        .transpose()
}

fn invalid_field() -> io::Error {
    invalid("invalid Flow page field")
}

struct Config {
    repo: String,
    base_branch: String,
    paperclip_web_url: String,
}

impl Config {
    fn view(&self) -> Value {
        json!({"repo": self.repo, "base_branch": self.base_branch, "paperclip_web_url": self.paperclip_web_url})
    }
}

fn read_config(state: &Path) -> io::Result<Option<Config>> {
    optional_json(&state.join("config.json"))?
        .map(|v| {
            required(&v, "project_id", Value::as_str)?;
            Ok(Config {
                repo: required(&v, "repo", Value::as_str)?.to_owned(),
                base_branch: required(&v, "base_branch", Value::as_str)?.to_owned(),
                paperclip_web_url: required(&v, "paperclip_web_url", Value::as_str)?.to_owned(),
            })
        })
        .transpose()
}

struct Runs {
    rows: Vec<Value>,
    active: bool,
}

fn run_ids(state: &Path) -> io::Result<BTreeSet<String>> {
    let entries = match fs::read_dir(runfile::dir(state)) {
        Ok(entries) => entries,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(error) => return Err(error),
    };
    let mut ids = BTreeSet::new();
    for entry in entries {
        if let Some(name) = entry?.file_name().to_str()
            && let Some(id) = name
                .strip_suffix(".json.settled")
                .or_else(|| name.strip_suffix(".json"))
        {
            ids.insert(id.to_owned());
        }
    }
    Ok(ids)
}

fn read_runs(
    state: &Path,
    ids: BTreeSet<String>,
    day_start: u64,
    open_runs: &HashSet<&str>,
    config: Option<&Config>,
    unavailable: &mut Vec<String>,
) -> Runs {
    let mut active = false;
    let mut rows = Vec::new();
    for id in ids {
        let read = (|| {
            let path = runfile::path(state, &id)?;
            match optional_json(&runfile::settled(&path))? {
                Some(record) => run_view(&record, &id, false, config),
                None => {
                    active = true;
                    run_view(&read_json(&path)?, &id, true, config)
                }
            }
        })();
        match read {
            Ok((start, settled_at, row))
                if settled_at.is_none_or(|at| at >= day_start)
                    || open_runs.contains(id.as_str()) =>
            {
                rows.push((start, id, row));
            }
            Ok(_) => {}
            Err(_) => unavailable.push(format!("run:{id}")),
        }
    }
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    Runs {
        rows: rows.into_iter().map(|(_, _, row)| row).collect(),
        active,
    }
}

fn run_view(
    record: &Value,
    id: &str,
    active: bool,
    config: Option<&Config>,
) -> io::Result<(u64, Option<u64>, Value)> {
    if required(record, "run_id", Value::as_str)? != id {
        return Err(invalid_field());
    }
    let start = required(record, "start_unix_secs", Value::as_u64)?;
    let issue_key = nullable(record, "issue_key", Value::as_str)?;
    let (state, settled_at, settled) = match record.get("settled").filter(|v| !v.is_null()) {
        Some(v) => {
            let outcome = required(v, "outcome", Value::as_str)?;
            let at = required(v, "at_unix_secs", Value::as_u64)?;
            (
                outcome,
                Some(at),
                json!({
                    "outcome": outcome,
                    "cause": required(v, "cause", Value::as_str)?,
                    "command_result": required(v, "command_result", Value::as_str)?,
                    "publish_result": nullable(v, "publish_result", Value::as_str)?,
                    "exit_code": nullable(v, "exit_code", Value::as_i64)?,
                    "paperclip_status": nullable(v, "paperclip_status", Value::as_str)?,
                    "at_unix_secs": at,
                }),
            )
        }
        None if active => ("working", None, Value::Null),
        None => return Err(invalid_field()),
    };
    let link = config
        .zip(issue_key)
        .and_then(|(config, key)| paperclip_link(&config.paperclip_web_url, key));
    Ok((
        start,
        settled_at,
        json!({
            "run_id": id,
            "issue_id": nullable(record, "issue_id", Value::as_str)?,
            "issue_key": issue_key,
            "issue_title": nullable(record, "issue_title", Value::as_str)?,
            "project_id": nullable(record, "project_id", Value::as_str)?,
            "repo": nullable(record, "repo", Value::as_str)?,
            "base_branch": nullable(record, "base_branch", Value::as_str)?,
            "base_commit": null,
            "workspace": nullable(record, "workspace", Value::as_str)?,
            "start_unix_secs": start,
            "cmd_started_unix_secs": nullable(record, "cmd_started_unix_secs", Value::as_u64)?,
            "deadline_unix_secs": nullable(record, "deadline_unix_secs", Value::as_u64)?,
            "cost_usd": null,
            "publish_started_unix_secs": nullable(record, "publish_started_unix_secs", Value::as_u64)?,
            "settled": settled,
            "state": state,
            "paperclip_url": link,
        }),
    ))
}

fn paperclip_link(base: &str, key: &str) -> Option<String> {
    let (scheme, remainder) = base.split_once("://")?;
    if !matches!(scheme.to_ascii_lowercase().as_str(), "http" | "https")
        || base
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || c == '\\')
    {
        return None;
    }
    let authority = remainder.split(['/', '?', '#']).next()?;
    if !valid_authority(authority) {
        return None;
    }
    let base = base.split(['?', '#']).next()?.trim_end_matches('/');
    let (prefix, _) = key.rsplit_once('-')?;
    if prefix.is_empty() || matches!(prefix, "." | "..") {
        return None;
    }
    Some(format!(
        "{base}/{}/issues/{}",
        encode_segment(prefix),
        encode_segment(key)
    ))
}

fn valid_authority(authority: &str) -> bool {
    let (valid_host, port) = if let Some(ip) = authority.strip_prefix('[') {
        let Some((host, after)) = ip.split_once(']') else {
            return false;
        };
        let Some(port) = after
            .strip_prefix(':')
            .or_else(|| after.is_empty().then_some(""))
        else {
            return false;
        };
        (host.parse::<std::net::Ipv6Addr>().is_ok(), port)
    } else {
        let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
        let valid_host = host.bytes().any(|b| b.is_ascii_alphanumeric())
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'));
        (valid_host, port)
    };
    valid_host
        && (port.is_empty()
            || port.bytes().all(|b| b.is_ascii_digit()) && port.parse::<u16>().is_ok())
}

fn encode_segment(segment: &str) -> String {
    const HEX: &[u8] = b"0123456789ABCDEF";
    let mut encoded = String::new();
    for byte in segment.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            encoded.push('%');
            encoded.push(char::from(HEX[usize::from(byte >> 4)]));
            encoded.push(char::from(HEX[usize::from(byte & 15)]));
        }
    }
    encoded
}

fn need_view(entry: &needs::Entry) -> Value {
    json!({
        "id": entry.id,
        "kind": entry.kind,
        "issue_id": entry.issue_id,
        "run_id": entry.run_id,
        "issue_key": entry.issue_key,
        "cause": entry.cause,
        "command_result": entry.command_result,
        "exit_code": entry.exit_code,
        "at_unix_secs": entry.at_unix_secs,
        "handled_unix_secs": entry.handled_unix_secs,
        "newer_run_id": entry.newer_run_id,
    })
}

fn read_watchdog(state: &Path, now: u64, active: Option<bool>) -> io::Result<Value> {
    if let Some(record) = optional_json(&state.join("watchdog.json"))? {
        let last = required(&record, "last_check_unix_secs", Value::as_u64)?;
        let tick = required(&record, "tick_secs", Value::as_u64)?;
        let health = if now.saturating_sub(last) > tick.saturating_mul(3) {
            "stale"
        } else {
            "ok"
        };
        return Ok(json!({"last_check_unix_secs": last, "tick_secs": tick, "state": health}));
    }
    let health = if active.ok_or_else(invalid_field)? {
        "missing"
    } else {
        "no_data"
    };
    Ok(json!({"last_check_unix_secs": null, "tick_secs": null, "state": health}))
}

fn read_sources(state: &Path) -> io::Result<Vec<Value>> {
    let record = optional_json(&state.join("sources.json"))?;
    let map = record
        .as_ref()
        .map(|v| v.as_object().ok_or_else(invalid_field))
        .transpose()?;
    ["linear", "slack"]
        .into_iter()
        .map(|name| {
            let Some(v) = map.and_then(|v| v.get(name)) else {
                return Ok(
                    json!({"name": name, "state": "not_set_up", "since_unix_secs": null,
                "last_event_unix_secs": null, "last_error": null}),
                );
            };
            Ok(json!({
                "name": name,
                "state": required(v, "state", Value::as_str)?,
                "since_unix_secs": required(v, "since_unix_secs", Value::as_u64)?,
                "last_event_unix_secs": nullable(v, "last_event_unix_secs", Value::as_u64)?,
                "last_error": nullable(v, "last_error", Value::as_str)?,
            }))
        })
        .collect()
}

#[derive(Default)]
struct EventRead {
    rows: VecDeque<Value>,
    ignored: u64,
}

fn read_events(state: &Path, stopped: Option<u64>) -> io::Result<EventRead> {
    let file = match File::open(state.join("events.jsonl")) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(EventRead::default()),
        Err(error) => return Err(error),
    };
    let mut reader = BufReader::new(file);
    let mut read = EventRead::default();
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? != 0 {
        if line.last() != Some(&b'\n') {
            break;
        }
        let v: Value = serde_json::from_slice(&line).map_err(io::Error::other)?;
        line.clear();
        let source = required(&v, "source", Value::as_str)?;
        let delivery = nullable(&v, "delivery_id", Value::as_str)?;
        let at = required(&v, "at_unix_secs", Value::as_u64)?;
        let result = required(&v, "result", Value::as_str)?;
        if stopped.is_some_and(|t| at >= t) && result == "ignored_stopped" {
            read.ignored += 1;
        }
        if let Some(delivery) = delivery {
            read.rows
                .retain(|row| row["source"] != source || row["delivery_id"] != delivery);
        }
        read.rows.push_front(json!({
            "at_unix_secs": at,
            "source": source,
            "delivery_id": delivery,
            "verified": required(&v, "verified", Value::as_bool)?,
            "filter": nullable(&v, "filter", Value::as_str)?,
            "duplicate": required(&v, "duplicate", Value::as_bool)?,
            "item_key": nullable(&v, "item_key", Value::as_str)?,
            "sender": nullable(&v, "sender", Value::as_str)?,
            "action": nullable(&v, "action", Value::as_str)?,
            "result": result,
            "routine_run_id": nullable(&v, "routine_run_id", Value::as_str)?,
            "issue_id": nullable(&v, "issue_id", Value::as_str)?,
            "error": nullable(&v, "error", Value::as_str)?,
        }));
        read.rows.truncate(EVENT_LIMIT);
    }
    Ok(read)
}
