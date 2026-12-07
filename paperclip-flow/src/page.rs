//! Allowlisted version-1 view of the local Flow state for `swarm serve`.

mod paperclip;
mod tree;

pub use paperclip::PaperclipCache;

use crate::{
    flow_event::{EVENTS_FILE, EventResult, Line, read_line},
    invalid,
    needs::{self, nullable, string, take},
    push_answer, read_json, resolve,
    runfile::{self, Config, field},
};
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeSet, HashSet, VecDeque},
    fs::File,
    io::{self, BufReader},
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

    let stopped = section("stopped", runfile::StopFlag::read(state), &mut unavailable).flatten();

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
        .filter(|entry| entry.is_open())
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
    let event_read = section(
        "events",
        read_events(state, stopped.as_ref().map(|flag| flag.at)),
        &mut unavailable,
    );

    let needs = needs.map(|rows| {
        rows.iter()
            .map(|entry| {
                need_view(
                    state,
                    entry,
                    clock.now_unix_secs,
                    config.as_ref(),
                    &mut unavailable,
                )
            })
            .collect::<Vec<_>>()
    });
    let ignored_while_stopped = event_read.as_ref().map_or(0, |read| read.ignored);

    json!({
        "version": 1,
        "now_unix_secs": clock.now_unix_secs,
        "day_start_unix_secs": clock.day_start_unix_secs,
        "config": config.as_ref().map(config_view),
        "stopped": stopped.map(|flag| flag.to_json()),
        "ignored_while_stopped": ignored_while_stopped,
        "watchdog": watchdog,
        "sources": sources,
        "runs": runs.map(|runs| runs.rows),
        "needs": needs,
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

fn object(value: Value) -> io::Result<Map<String, Value>> {
    needs::json_object(value).ok_or_else(invalid_field)
}

fn optional<T>(
    fields: &mut Map<String, Value>,
    key: &str,
    parse: impl FnOnce(Value) -> Option<T>,
) -> io::Result<Option<T>> {
    if fields.contains_key(key) {
        take(fields, key, nullable(parse))
    } else {
        Ok(None)
    }
}

fn invalid_field() -> io::Error {
    invalid("invalid Flow page field")
}

fn config_view(config: &Config) -> Value {
    json!({
        "repo": config.repo, "base_branch": config.base_branch,
        "paperclip_web_url": config.paperclip_web_url, "tree_task_limit": config.tree_task_limit,
    })
}

fn read_config(state: &Path) -> io::Result<Option<Config>> {
    match Config::read(state) {
        Ok(config) => Ok(Some(config)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

struct Runs {
    rows: Vec<Value>,
    active: bool,
}

fn run_ids(state: &Path) -> io::Result<BTreeSet<String>> {
    let mut ids = BTreeSet::new();
    for path in runfile::scan(state, true)? {
        let path = path?;
        let stem = path.file_stem().unwrap_or_default();

        let id = if runfile::is_settled(&path) {
            Path::new(stem).file_stem().unwrap_or_default()
        } else {
            stem
        };
        if let Some(id) = id.to_str() {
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
                Some(record) => run_view(record, &id, false, config),
                None => {
                    active = true;
                    run_view(read_json(&path)?, &id, true, config)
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
    record: Value,
    id: &str,
    active: bool,
    config: Option<&Config>,
) -> io::Result<(u64, Option<u64>, Value)> {
    let mut fields = object(record)?;
    if take(&mut fields, field::RUN_ID, string)? != id {
        return Err(invalid_field());
    }
    let start = take(&mut fields, field::START, |v| v.as_u64())?;
    let issue_key = optional(&mut fields, "issue_key", string)?;

    let settled = optional(&mut fields, "settled", |v| object(v).ok())?;
    let (state, settled_at, settled) = match settled {
        Some(mut fields) => {
            let outcome = take(&mut fields, "outcome", string)?;
            let at = take(&mut fields, "at_unix_secs", |v| v.as_u64())?;

            let view = json!({
                "outcome": outcome,
                "cause": take(&mut fields, "cause", string)?,
                "command_result": take(&mut fields, "command_result", string)?,
                "publish_result": optional(&mut fields, "publish_result", string)?,
                "exit_code": optional(&mut fields, "exit_code", |v| v.as_i64())?,
                "paperclip_status": optional(&mut fields, "paperclip_status", string)?,
                "at_unix_secs": at,
            });
            (outcome, Some(at), view)
        }
        None if active => (String::from("working"), None, Value::Null),
        None => return Err(invalid_field()),
    };

    let link = config
        .zip(issue_key.as_deref())
        .and_then(|(config, key)| paperclip_link(&config.paperclip_web_url, key));

    Ok((
        start,
        settled_at,
        json!({
            "run_id": id,
            "issue_id": optional(&mut fields, field::ISSUE_ID, string)?,
            "issue_key": issue_key,
            "issue_title": optional(&mut fields, "issue_title", string)?,
            "parent_issue_id": optional(&mut fields, field::PARENT_ISSUE_ID, string)?,
            "project_id": optional(&mut fields, "project_id", string)?,
            "repo": optional(&mut fields, "repo", string)?,
            "base_branch": optional(&mut fields, "base_branch", string)?,
            "base_commit": null,
            "workspace": optional(&mut fields, "workspace", string)?,

            "start_unix_secs": start,
            "cmd_started_unix_secs": optional(&mut fields, "cmd_started_unix_secs", |v| v.as_u64())?,
            "deadline_unix_secs": optional(&mut fields, field::DEADLINE, |v| v.as_u64())?,
            "cost_usd": null,
            "publish_started_unix_secs": optional(&mut fields, "publish_started_unix_secs", |v| v.as_u64())?,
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

fn need_view(
    state: &Path,
    entry: &needs::Entry,
    now: u64,
    config: Option<&Config>,
    unavailable: &mut Vec<String>,
) -> Value {
    let mut view = json!({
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
    });

    if entry.kind == needs::SOURCE_CLOSED && entry.is_open() {
        match runfile::source_stop(state, &entry.run_id) {
            Ok(runfile::SourceStop::Unclaimed) => (),
            Ok(runfile::SourceStop::Pending) => view["stop_claimed"] = true.into(),
            Ok(runfile::SourceStop::Settled) => {
                view["stop_claimed"] = true.into();
                view["stop_settled"] = true.into();
            }
            Err(_) => {
                view["stop_claimed"] = true.into();
                unavailable.push(format!("stop_claim:{}", entry.run_id));
            }
        }
    }

    if let Some(key) = entry.extra(needs::RESTARTED_ISSUE_KEY) {
        view[needs::RESTARTED_ISSUE_KEY] = key.clone();
    }

    // The page offers the push answers and Start again from these flags, so the kinds have one
    // list each, in needs.rs.
    if needs::RESTARTABLE.contains(&entry.kind.as_str()) {
        view["restartable"] = true.into();
    }
    if needs::HELD_PUSH.contains(&entry.kind.as_str()) {
        view["held_push"] = true.into();
    }

    if entry.is_open() && needs::HELD_PUSH.contains(&entry.kind.as_str()) {
        match push_answer::read(state, &entry.run_id) {
            Ok(Some(answer)) => view["push"] = push_answer::view(&answer, now),
            Ok(None) => (),
            Err(_) => unavailable.push(format!("push_answer:{}", entry.run_id)),
        }
    }

    if entry.kind == needs::ASK_FIRST {
        view["deadline_unix_secs"] = config
            .and_then(|config| config.ask_first_deadline_secs().ok())
            .map(|secs| entry.at_unix_secs + secs)
            .into();
    }

    if entry.is_wake_unknown() {
        match resolve::pending(state, &entry.id) {
            Ok(true) => view["resolving"] = true.into(),
            Ok(false) => (),
            Err(_) => unavailable.push(format!("wake_resolution:{}", entry.id)),
        }
    }

    view
}

fn read_watchdog(state: &Path, now: u64, active: Option<bool>) -> io::Result<Value> {
    if let Some(record) = optional_json(&state.join("watchdog.json"))? {
        let mut fields = object(record)?;
        let last = take(&mut fields, "last_check_unix_secs", |v| v.as_u64())?;
        let tick = take(&mut fields, "tick_secs", |v| v.as_u64())?;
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
    let mut sources = optional_json(&state.join("sources.json"))?
        .map(object)
        .transpose()?
        .unwrap_or_default();

    ["linear", "slack"]
        .into_iter()
        .map(|name| {
            let Some(record) = sources.remove(name) else {
                return Ok(
                    json!({"name": name, "state": "not_set_up", "since_unix_secs": null,
                "last_event_unix_secs": null, "last_error": null}),
                );
            };

            let mut fields = object(record)?;
            Ok(json!({
                "name": name,
                "state": take(&mut fields, "state", string)?,
                "since_unix_secs": take(&mut fields, "since_unix_secs", |v| v.as_u64())?,
                "last_event_unix_secs": optional(&mut fields, "last_event_unix_secs", |v| v.as_u64())?,
                "last_error": optional(&mut fields, "last_error", string)?,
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
    let file = match File::open(state.join(EVENTS_FILE)) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(EventRead::default()),
        Err(error) => return Err(error),
    };
    let mut reader = BufReader::new(file);
    let mut read = EventRead::default();
    let mut line = Vec::new();

    while matches!(read_line(&mut reader, &mut line)?, Line::Complete) {
        let mut fields = object(serde_json::from_slice(&line).map_err(io::Error::other)?)?;
        let source = take(&mut fields, "source", string)?;
        let delivery = optional(&mut fields, "delivery_id", string)?;
        let at = take(&mut fields, "at_unix_secs", |v| v.as_u64())?;
        let result = take(&mut fields, "result", string)?;

        if stopped.is_some_and(|t| at >= t)
            && EventResult::parse(&result) == Some(EventResult::IgnoredStopped)
        {
            read.ignored += 1;
        }
        if let Some(delivery) = delivery.as_deref() {
            read.rows
                .retain(|row| row["source"] != source || row["delivery_id"] != delivery);
        }

        read.rows.push_front(json!({
            "at_unix_secs": at,
            "source": source,
            "delivery_id": delivery,
            "verified": take(&mut fields, "verified", |v| v.as_bool())?,
            "filter": optional(&mut fields, "filter", string)?,
            "duplicate": take(&mut fields, "duplicate", |v| v.as_bool())?,
            "item_key": optional(&mut fields, "item_key", string)?,
            "sender": optional(&mut fields, "sender", string)?,
            "action": optional(&mut fields, "action", string)?,
            "result": result,
            "routine_run_id": optional(&mut fields, "routine_run_id", string)?,
            "issue_id": optional(&mut fields, "issue_id", string)?,
            "error": optional(&mut fields, "error", string)?,
        }));

        read.rows.truncate(EVENT_LIMIT);
    }

    Ok(read)
}
