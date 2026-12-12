//! Delivered handoff pairing and Lead decision resolution for `/api/flow`.

use super::db::{NON_SEEDED_THREADS, PAGE_LIMIT, QueueTime, queue_row_json};
use rusqlite::Connection;
use serde_json::Value;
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
const SENT_SCAN_LIMIT: usize = 500;
const BOUNDARY_BACKFILL_LIMIT: i64 = 50;
const RESOLUTION_SCAN_LIMIT: usize = 2000;
const THREAD_SYNC_WINDOW_SECS: i64 = 2;
const LEAD_SPAWN_PREFIX: &str = "lead_spawn:";
const LEAD_SKIP_PREFIX: &str = "lead_skip:";
const LEAD_NOTIFY_PREFIX: &str = "lead_notify_dm:";
const LEAD_FOLLOWUP_PREFIX: &str = "lead_followup:";

type ResolutionEntry = (i64, i64, Option<String>);
type ResolutionMap = HashMap<String, Vec<ResolutionEntry>>;
pub(super) type MatchedHandoffs = HashMap<String, (String, String)>;

struct SentCandidate {
    id: i64,
    event_key: String,
    item_key: String,
    source: String,
    title: String,
    status: String,
    created_unix_secs: i64,
    delivered_unix_secs: Option<i64>,
}

#[derive(Default)]
pub(super) struct SentReadResult {
    pub(super) sent_events: Vec<Value>,
    pub(super) sent_total: i64,
    pub(super) sent_capped: bool,
    pub(super) unresolved_keys: HashSet<String>,
    pub(super) matched_handoffs: MatchedHandoffs,
}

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

fn read_resolution_events(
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

fn consume_boundary_handoffs<'a>(
    conn: &Connection,
    max_dropped_id: i64,
    candidates: &[SentCandidate],
    resolved: &'a ResolutionMap,
    cursors: &mut HashMap<&'a str, usize>,
    matched_handoffs: &mut MatchedHandoffs,
) -> rusqlite::Result<()> {
    // Only keys present in both surviving candidates and resolved decisions can steal a dropped row's match.
    let mut earliest_by_key: HashMap<&'a str, i64> = HashMap::new();
    for c in candidates {
        if let Some((key, _)) = resolved.get_key_value(&c.item_key) {
            earliest_by_key
                .entry(key.as_str())
                .or_insert(c.created_unix_secs);
        }
    }
    if earliest_by_key.is_empty() {
        return Ok(());
    }

    let filter = lead_decision_sql_filter();
    let mut prev_ev_stmt = conn.prepare(&format!(
        "SELECT MAX(received_unix_secs) FROM events \
         WHERE received_unix_secs < ?1 AND {filter} \
           AND (item_key = ?2 OR event_key = ?3 \
                OR substr(event_key, 1, length(?4)) = ?4 \
                OR substr(event_key, 1, length(?5)) = ?5 \
                OR substr(event_key, 1, length(?6)) = ?6)"
    ))?;
    let mut prev_thread_stmt = conn.prepare(&format!(
        "SELECT MAX(created_unix_secs) FROM threads \
         WHERE {NON_SEEDED_THREADS} AND item_key = ?1 AND created_unix_secs < ?2"
    ))?;
    let mut dropped_stmt = conn.prepare(
        "SELECT event_key, title, created_unix_secs FROM lead_queue \
         WHERE status = 'delivered' AND item_key = ?1 AND id <= ?2 AND created_unix_secs > ?3 \
         ORDER BY created_unix_secs ASC, id ASC LIMIT ?4",
    )?;

    for (key, earliest_ts) in earliest_by_key {
        let Some(list) = resolved.get(key) else {
            continue;
        };
        let skip_exact = format!("{LEAD_SKIP_PREFIX}{key}");
        let skip_at = format!("{LEAD_SKIP_PREFIX}{key}@");
        let notify_at = format!("{LEAD_NOTIFY_PREFIX}{key}@");
        let followup_col = format!("{LEAD_FOLLOWUP_PREFIX}{key}:");

        let ev_prev = prev_ev_stmt
            .query_row(
                rusqlite::params![
                    earliest_ts,
                    key,
                    skip_exact,
                    skip_at,
                    notify_at,
                    followup_col
                ],
                |r| r.get::<_, Option<i64>>(0),
            )?
            .unwrap_or(-1);
        let thread_prev = prev_thread_stmt
            .query_row(rusqlite::params![key, earliest_ts], |r| {
                r.get::<_, Option<i64>>(0)
            })?
            .unwrap_or(-1);
        let after_ts = ev_prev.max(thread_prev);

        let dropped = dropped_stmt
            .query_map(
                rusqlite::params![key, max_dropped_id, after_ts, BOUNDARY_BACKFILL_LIMIT],
                |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, i64>(2)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let idx = cursors.entry(key).or_insert(0);
        for (event_key, title, created_ts) in dropped {
            while *idx < list.len() && list[*idx].0 < created_ts {
                *idx += 1;
            }
            if *idx < list.len() {
                if let Some(dec_key) = &list[*idx].2 {
                    matched_handoffs.insert(dec_key.clone(), (event_key, title));
                }
                *idx += 1;
            }
        }
    }

    Ok(())
}

pub(super) fn read_sent_events(conn: &Connection) -> rusqlite::Result<SentReadResult> {
    // Fetch SENT_SCAN_LIMIT + 1 delivered rows via idx_lead_queue_status_id(status, id) so >500 sets sent_capped.
    let mut stmt = conn.prepare(
        "SELECT id, event_key, item_key, source, title, status, created_unix_secs, delivered_unix_secs \
         FROM lead_queue WHERE status = 'delivered' ORDER BY id DESC LIMIT ?1",
    )?;

    let mut candidates = stmt
        .query_map([(SENT_SCAN_LIMIT + 1) as i64], |row| {
            Ok(SentCandidate {
                id: row.get(0)?,
                event_key: row.get(1)?,
                item_key: row.get(2)?,
                source: row.get(3)?,
                title: row.get(4)?,
                status: row.get(5)?,
                created_unix_secs: row.get(6)?,
                delivered_unix_secs: row.get(7)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    if candidates.is_empty() {
        return Ok(SentReadResult::default());
    }

    let mut sent_capped = false;
    let mut dropped_id: Option<i64> = None;
    if candidates.len() > SENT_SCAN_LIMIT {
        dropped_id = candidates.pop().map(|c| c.id);
        sent_capped = true;
    }

    candidates.sort_by_key(|c| (c.created_unix_secs, c.id));
    let min_created = candidates[0].created_unix_secs;
    let (resolved, cutoff_ts) = read_resolution_events(conn, min_created)?;

    // Drop candidates at or below a resolution-scan cutoff so truncated history never reports false unresolved handoffs.
    if let Some(cutoff) = cutoff_ts {
        let before = candidates.len();
        candidates.retain(|c| c.created_unix_secs > cutoff);
        sent_capped = sent_capped || candidates.len() < before;
    }

    // Match each Lead decision 1-to-1 chronologically to delivered handoffs so one skip cannot clear a newer head.
    let mut cursors: HashMap<&str, usize> = HashMap::new();
    let mut unresolved = Vec::new();
    let mut matched_handoffs: MatchedHandoffs = HashMap::new();

    if let Some(max_dropped_id) = dropped_id {
        consume_boundary_handoffs(
            conn,
            max_dropped_id,
            &candidates,
            &resolved,
            &mut cursors,
            &mut matched_handoffs,
        )?;
    }

    for c in candidates {
        if let Some((key, list)) = resolved.get_key_value(&c.item_key) {
            let idx = cursors.entry(key.as_str()).or_insert(0);
            while *idx < list.len() && list[*idx].0 < c.created_unix_secs {
                *idx += 1;
            }

            if *idx < list.len() {
                if let Some(dec_key) = &list[*idx].2 {
                    matched_handoffs
                        .insert(dec_key.clone(), (c.event_key.clone(), c.title.clone()));
                }
                *idx += 1;
                continue;
            }
        }
        unresolved.push(c);
    }

    unresolved.sort_by(|a, b| {
        let a_ts = a.delivered_unix_secs.unwrap_or(a.created_unix_secs);
        let b_ts = b.delivered_unix_secs.unwrap_or(b.created_unix_secs);
        b_ts.cmp(&a_ts).then_with(|| b.id.cmp(&a.id))
    });

    let sent_total = unresolved.len() as i64;
    let unresolved_keys: HashSet<String> = unresolved.iter().map(|c| c.event_key.clone()).collect();

    let sent_events = unresolved
        .into_iter()
        .take(PAGE_LIMIT)
        .map(|c| {
            queue_row_json(
                &c.event_key,
                &c.item_key,
                &c.source,
                &c.title,
                &c.status,
                c.created_unix_secs,
                QueueTime::Delivered(c.delivered_unix_secs),
            )
        })
        .collect();

    Ok(SentReadResult {
        sent_events,
        sent_total,
        sent_capped,
        unresolved_keys,
        matched_handoffs,
    })
}
