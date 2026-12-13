//! Delivered handoff pairing and Lead decision resolution for `/api/flow`.

use super::db::{NON_SEEDED_THREADS, PAGE_LIMIT, QueueTime, queue_row_json};
#[cfg(test)]
pub(super) use super::db_decisions::lead_decision_in_clause;
pub(super) use super::db_decisions::{
    LEAD_FOLLOWUP_PREFIX, LEAD_NOTIFY_PREFIX, LEAD_SKIP_PREFIX, ResolutionEntry, ResolutionMap,
    lead_decision_sql_filter, parse_decision_item_key, read_resolution_events,
};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const SENT_SCAN_LIMIT: usize = 500;
const BOUNDARY_BACKFILL_LIMIT: i64 = 50;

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

impl SentCandidate {
    fn handoff_ts(&self) -> i64 {
        self.delivered_unix_secs.unwrap_or(self.created_unix_secs)
    }
}

#[derive(Default)]
pub(super) struct SentReadResult {
    pub(super) sent_events: Vec<Value>,
    pub(super) sent_total: i64,
    pub(super) sent_capped: bool,
    pub(super) unresolved_keys: HashSet<String>,
    pub(super) matched_handoffs: MatchedHandoffs,
}

fn consume_boundary_handoffs(
    conn: &Connection,
    max_dropped_id: i64,
    candidates: &[SentCandidate],
    resolved: &ResolutionMap,
    matched_handoffs: &mut MatchedHandoffs,
) -> rusqlite::Result<HashSet<(String, usize)>> {
    let mut dropped_matched: HashSet<(String, usize)> = HashSet::new();

    // Only keys present in both surviving candidates and resolved decisions can steal a dropped row's match.
    let mut earliest_by_key: HashMap<&str, i64> = HashMap::new();
    for c in candidates {
        if let Some((key, _)) = resolved.get_key_value(&c.item_key) {
            earliest_by_key
                .entry(key.as_str())
                .and_modify(|ts| *ts = (*ts).min(c.created_unix_secs))
                .or_insert(c.created_unix_secs);
        }
    }
    if earliest_by_key.is_empty() {
        return Ok(dropped_matched);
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
        "SELECT event_key, title, created_unix_secs, delivered_unix_secs FROM lead_queue \
         WHERE status = 'delivered' AND item_key = ?1 AND id <= ?2 AND created_unix_secs > ?3 \
         ORDER BY COALESCE(delivered_unix_secs, created_unix_secs) ASC, created_unix_secs ASC, id ASC LIMIT ?4",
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
                        r.get::<_, Option<i64>>(3)?,
                    ))
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        let mut idx = 0usize;
        for (event_key, title, created_ts, delivered_ts) in dropped {
            let handoff_ts = delivered_ts.unwrap_or(created_ts);
            while idx < list.len() && list[idx].0 < handoff_ts && list[idx].0 < created_ts {
                idx += 1;
            }
            if idx < list.len() {
                dropped_matched.insert((key.to_owned(), idx));
                if let Some(dec_key) = &list[idx].2 {
                    matched_handoffs.insert(dec_key.clone(), (event_key, title));
                }
                idx += 1;
            }
        }
    }

    Ok(dropped_matched)
}

/// Resolve one item's delivered handoffs chronologically.
/// A decision at timestamp T supersedes every handoff delivered at or before T (while keeping
/// deliveries after T unresolved). Same-second decisions pair 1-to-1 when enough handoffs exist.
fn resolve_item_candidates(
    key: &str,
    candidates: &[SentCandidate],
    decisions: &[ResolutionEntry],
    dropped_matched: &HashSet<(String, usize)>,
    matched_handoffs: &mut MatchedHandoffs,
) -> usize {
    let mut c_idx = 0usize;
    let mut j = 0usize;

    while j < decisions.len() && c_idx < candidates.len() {
        let d_ts = decisions[j].0;
        let mut same_ts_end = j + 1;
        while same_ts_end < decisions.len() && decisions[same_ts_end].0 == d_ts {
            same_ts_end += 1;
        }
        let same_ts_count = same_ts_end - j;

        let mut avail_end = c_idx;
        while avail_end < candidates.len() && candidates[avail_end].handoff_ts() <= d_ts {
            avail_end += 1;
        }

        if avail_end > c_idx {
            let mut cur = c_idx;
            for (offset, dec) in decisions[j..same_ts_end].iter().enumerate() {
                let remaining_decs = same_ts_count - offset;
                let remaining_avail = avail_end - cur;
                if remaining_avail == 0 {
                    break;
                }
                let take = if remaining_decs == 1 {
                    remaining_avail
                } else {
                    1
                };
                let latest = &candidates[cur + take - 1];
                if let Some(dec_key) = &dec.2 {
                    matched_handoffs.insert(
                        dec_key.clone(),
                        (latest.event_key.clone(), latest.title.clone()),
                    );
                }
                cur += take;
            }
            c_idx = cur;
        } else {
            // Fast new-Lead bootstrap fallback: decision recorded before poll_start wrote delivered_unix_secs.
            for (offset, dec) in decisions[j..same_ts_end].iter().enumerate() {
                if c_idx >= candidates.len() {
                    break;
                }
                let dec_idx = j + offset;
                if dropped_matched.contains(&(key.to_owned(), dec_idx)) {
                    continue;
                }
                if candidates[c_idx].created_unix_secs <= d_ts {
                    let matched = &candidates[c_idx];
                    if let Some(dec_key) = &dec.2 {
                        matched_handoffs.insert(
                            dec_key.clone(),
                            (matched.event_key.clone(), matched.title.clone()),
                        );
                    }
                    c_idx += 1;
                }
            }
        }

        j = same_ts_end;
    }

    c_idx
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

    let min_created = candidates
        .iter()
        .map(|c| c.created_unix_secs)
        .min()
        .unwrap_or(0);
    let (resolved, cutoff_ts) = read_resolution_events(conn, min_created)?;

    // Drop candidates at or below a resolution-scan cutoff so truncated history never reports false unresolved handoffs.
    if let Some(cutoff) = cutoff_ts {
        let before = candidates.len();
        candidates.retain(|c| c.created_unix_secs > cutoff);
        sent_capped = sent_capped || candidates.len() < before;
    }

    let mut matched_handoffs: MatchedHandoffs = HashMap::new();
    let dropped_matched = if let Some(max_dropped_id) = dropped_id {
        consume_boundary_handoffs(
            conn,
            max_dropped_id,
            &candidates,
            &resolved,
            &mut matched_handoffs,
        )?
    } else {
        HashSet::new()
    };

    let mut by_item: HashMap<String, Vec<SentCandidate>> = HashMap::new();
    let mut unresolved = Vec::new();
    for c in candidates {
        if resolved.contains_key(&c.item_key) {
            by_item.entry(c.item_key.clone()).or_default().push(c);
        } else {
            unresolved.push(c);
        }
    }

    for (key, mut item_candidates) in by_item {
        item_candidates.sort_by_key(|c| (c.handoff_ts(), c.created_unix_secs, c.id));
        let Some(decisions) = resolved.get(&key) else {
            unresolved.extend(item_candidates);
            continue;
        };
        let resolved_count = resolve_item_candidates(
            &key,
            &item_candidates,
            decisions,
            &dropped_matched,
            &mut matched_handoffs,
        );
        unresolved.extend(item_candidates.into_iter().skip(resolved_count));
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
