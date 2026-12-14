//! Lead decision event-key parsing and resolution-history reader for `/api/flow`.

use super::db::NON_SEEDED_THREADS;
use rusqlite::Connection;
use std::collections::{HashMap, HashSet};

// Order MUST match schema.sql idx_events_lead_decisions WHERE disposition IN (...) so SQLite selects the partial covering index.
pub(super) const LEAD_DECISION_DISPOSITIONS: &[&str] = &[
    "lead_spawned",
    "lead_followup",
    "lead_notified_dm",
    "review_chat_starting",
];
const THREAD_DECISIONS: &[&str] = &["lead_spawned", "lead_followup", "review_chat_starting"];
const LEAD_SKIP_DISPOSITION_PREFIX: &str = "lead_skipped:";
const LEAD_SKIP_DISPOSITION_END: &str = "lead_skipped;";
const RESOLUTION_SCAN_LIMIT: usize = 2000;
const THREAD_SYNC_WINDOW_SECS: i64 = 2;
const LEAD_SPAWN_PREFIX: &str = "lead_spawn:";
pub(super) const LEAD_SKIP_PREFIX: &str = "lead_skip:";
pub(super) const LEAD_NOTIFY_PREFIX: &str = "lead_notify_dm:";
pub(super) const LEAD_FOLLOWUP_PREFIX: &str = "lead_followup:";

pub(super) type ResolutionEntry = (i64, i64, Option<String>);
pub(super) type ResolutionMap = HashMap<String, Vec<ResolutionEntry>>;

fn strip_at_suffix(s: &str) -> Option<&str> {
    let (head, tail) = s.rsplit_once('@')?;
    (!head.is_empty() && !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit()))
        .then_some(head)
}

pub(super) fn parse_decision_item_key(event_key: &str) -> Option<&str> {
    if let Some(rest) = event_key.strip_prefix(LEAD_SKIP_PREFIX) {
        let key = strip_at_suffix(rest).unwrap_or(rest);
        return (!key.is_empty()).then_some(key);
    }

    if let Some(rest) = event_key.strip_prefix(LEAD_NOTIFY_PREFIX) {
        return strip_at_suffix(rest);
    }

    if let Some(rest) = event_key.strip_prefix(LEAD_FOLLOWUP_PREFIX) {
        // Both legacy `<key>:<sess8>` and current `<key>:<sess8>@<ns>` keep `<key>` before the last `:`.
        let (key, _sess) = rest.rsplit_once(':')?;
        return (!key.is_empty()).then_some(key);
    }

    None
}

fn parse_spawn_start_id(event_key: &str) -> Option<(&str, &str)> {
    let rest = event_key.strip_prefix(LEAD_SPAWN_PREFIX)?;
    let (item_key, start_id) = rest.rsplit_once(':')?;
    (!item_key.is_empty() && !start_id.is_empty()).then_some((item_key, start_id))
}

fn parse_followup_session_prefix(event_key: &str) -> Option<(&str, &str)> {
    let rest = event_key.strip_prefix(LEAD_FOLLOWUP_PREFIX)?;
    let without_ns = strip_at_suffix(rest).unwrap_or(rest);
    let (item_key, sess_prefix) = without_ns.rsplit_once(':')?;
    (!item_key.is_empty() && !sess_prefix.is_empty()).then_some((item_key, sess_prefix))
}

fn is_thread_creating_decision(disposition: &str) -> bool {
    THREAD_DECISIONS.contains(&disposition)
}

pub(super) fn lead_decision_in_clause() -> String {
    LEAD_DECISION_DISPOSITIONS
        .iter()
        .map(|d| format!("'{d}'"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(super) fn lead_decision_sql_filter() -> String {
    let exact = lead_decision_in_clause();

    // Matches schema.sql idx_events_lead_decisions exact IN order and range bounds so SQLite picks the covering index.
    format!(
        "(disposition IN ({exact}) OR \
         (disposition >= '{LEAD_SKIP_DISPOSITION_PREFIX}' AND disposition < '{LEAD_SKIP_DISPOSITION_END}'))"
    )
}

fn has_nearby_ts(list: Option<&Vec<i64>>, ts: i64) -> bool {
    list.is_some_and(|vals| {
        vals.iter()
            .any(|&v| (v - ts).abs() <= THREAD_SYNC_WINDOW_SECS)
    })
}

fn trim_scan_cutoff<T>(rows: &mut Vec<T>, limit: usize, ts_of: impl Fn(&T) -> i64) -> Option<i64> {
    if rows.len() > limit
        && let Some(extra) = rows.pop()
    {
        return Some(ts_of(&extra));
    }

    None
}

pub(super) fn read_resolution_events(
    conn: &Connection,
    since_unix_secs: i64,
) -> rusqlite::Result<(ResolutionMap, Option<i64>)> {
    let mut resolved = ResolutionMap::new();
    let mut thread_decisions: HashMap<String, Vec<i64>> = HashMap::new();
    let mut spawn_start_ids: HashSet<(String, String)> = HashSet::new();
    let mut followup_sessions: HashSet<(String, String)> = HashSet::new();
    let fetch_limit = (RESOLUTION_SCAN_LIMIT + 1) as i64;

    // Fetch RESOLUTION_SCAN_LIMIT + 1 via idx_events_lead_decisions so any truncation exposes its exact cutoff.
    let filter = lead_decision_sql_filter();
    let mut ev_stmt = conn.prepare(&format!(
        "SELECT rowid, event_key, item_key, received_unix_secs, disposition FROM events \
         WHERE received_unix_secs >= ?1 AND {filter} \
         ORDER BY received_unix_secs DESC, rowid DESC LIMIT ?2"
    ))?;

    let mut ev_rows = ev_stmt
        .query_map(rusqlite::params![since_unix_secs, fetch_limit], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, String>(4)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut cutoff_ts = trim_scan_cutoff(&mut ev_rows, RESOLUTION_SCAN_LIMIT, |r| r.3);

    for (rowid, event_key, item_key, ts, disposition) in ev_rows {
        let creates_thread = is_thread_creating_decision(&disposition);
        if let Some((spawn_item, start_id)) = parse_spawn_start_id(&event_key) {
            spawn_start_ids.insert((spawn_item.to_owned(), start_id.to_owned()));
        }
        if let Some((followup_item, sess_prefix)) = parse_followup_session_prefix(&event_key) {
            let tracked = item_key.as_deref().unwrap_or(followup_item);
            followup_sessions.insert((tracked.to_owned(), sess_prefix.to_owned()));
        }

        if let Some(trigger_key) = parse_decision_item_key(&event_key) {
            let trigger_owned = trigger_key.to_owned();
            resolved
                .entry(trigger_owned.clone())
                .or_default()
                .push((ts, rowid, Some(event_key)));

            if creates_thread {
                thread_decisions
                    .entry(trigger_owned.clone())
                    .or_default()
                    .push(ts);

                if let Some(tracked) = item_key
                    .as_deref()
                    .filter(|ik| *ik != trigger_owned.as_str())
                {
                    thread_decisions
                        .entry(tracked.to_owned())
                        .or_default()
                        .push(ts);
                }
            }
        } else if let Some(key) = item_key {
            if creates_thread {
                thread_decisions.entry(key.clone()).or_default().push(ts);
            }

            resolved
                .entry(key)
                .or_default()
                .push((ts, rowid, Some(event_key)));
        }
    }

    let mut thread_stmt = conn.prepare(&format!(
        "SELECT item_key, created_unix_secs, swarm_start_id, swarm_session_id FROM threads \
         WHERE {NON_SEEDED_THREADS} AND created_unix_secs >= ?1 \
         ORDER BY created_unix_secs DESC LIMIT ?2"
    ))?;

    let mut thread_rows = thread_stmt
        .query_map(rusqlite::params![since_unix_secs, fetch_limit], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, Option<String>>(2)?,
                row.get::<_, Option<String>>(3)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    if let Some(ts) = trim_scan_cutoff(&mut thread_rows, RESOLUTION_SCAN_LIMIT, |r| r.1) {
        cutoff_ts = Some(cutoff_ts.map_or(ts, |cur| cur.max(ts)));
    }

    for (key, ts, start_id, session_id) in thread_rows {
        let matched_spawn = start_id
            .as_deref()
            .is_some_and(|sid| spawn_start_ids.contains(&(key.clone(), sid.to_owned())));
        let matched_followup = session_id.as_deref().is_some_and(|sid| {
            let prefix: String = sid.chars().take(8).collect();
            !prefix.is_empty() && followup_sessions.contains(&(key.clone(), prefix))
        });

        // Dedupe threads by spawn start_id, follow-up session prefix (any delay), or nearby decision timestamp.
        if !matched_spawn && !matched_followup && !has_nearby_ts(thread_decisions.get(&key), ts) {
            resolved.entry(key).or_default().push((ts, i64::MAX, None));
        }
    }

    for vals in resolved.values_mut() {
        vals.sort_unstable_by_key(|(ts, rowid, _)| (*ts, *rowid));
    }

    Ok((resolved, cutoff_ts))
}
