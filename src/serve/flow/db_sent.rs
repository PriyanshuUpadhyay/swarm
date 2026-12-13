//! Delivered handoff pairing and Lead decision resolution for `/api/flow`.

use super::db::{NON_SEEDED_THREADS, PAGE_LIMIT, QueueTime, queue_row_json};
use super::db_decisions::{
    LEAD_FOLLOWUP_PREFIX, LEAD_NOTIFY_PREFIX, LEAD_SKIP_PREFIX, ResolutionEntry, ResolutionMap,
    lead_decision_sql_filter, read_resolution_events,
};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

const SENT_SCAN_LIMIT: usize = 500;
const BOUNDARY_BACKFILL_LIMIT: i64 = 50;
const LEAD_IDLE_GRACE_SECS: i64 = 30;

pub(super) struct MatchedHandoff {
    pub(super) latest_key: String,
    pub(super) title: String,
    pub(super) intake_keys: Vec<String>,
}

pub(super) type MatchedHandoffs = HashMap<String, MatchedHandoff>;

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
    pub(super) sent_stale_total: i64,
    pub(super) sent_capped: bool,
    pub(super) scanned_keys: HashSet<String>,
    pub(super) unresolved_keys: HashSet<String>,
    pub(super) matched_handoffs: MatchedHandoffs,
}

fn upsert_matched_handoff(
    matched_handoffs: &mut MatchedHandoffs,
    dec_key: &str,
    latest_key: String,
    title: String,
    keys: Vec<String>,
) {
    matched_handoffs
        .entry(dec_key.to_owned())
        .and_modify(|m| {
            m.latest_key = latest_key.clone();
            m.title = title.clone();
            m.intake_keys.extend(keys.iter().cloned());
        })
        .or_insert_with(|| MatchedHandoff {
            latest_key,
            title,
            intake_keys: keys,
        });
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

        let mut d_idx = 0usize;
        let mut j = 0usize;

        while j < list.len() && d_idx < dropped.len() {
            let d_ts = list[j].0;
            let mut same_ts_end = j + 1;
            while same_ts_end < list.len() && list[same_ts_end].0 == d_ts {
                same_ts_end += 1;
            }

            let mut avail_end = d_idx;
            while avail_end < dropped.len() {
                let handoff_ts = dropped[avail_end].3.unwrap_or(dropped[avail_end].2);
                if handoff_ts > d_ts {
                    break;
                }
                avail_end += 1;
            }

            if avail_end > d_idx {
                let mut cur = d_idx;
                let count = same_ts_end - j;

                for offset in 0..count {
                    let remaining_avail = avail_end - cur;
                    if remaining_avail == 0 {
                        break;
                    }
                    let take = if count - offset == 1 {
                        remaining_avail
                    } else {
                        1
                    };

                    let dec_idx = j + offset;
                    dropped_matched.insert((key.to_owned(), dec_idx));
                    if let Some(dec_key) = &list[dec_idx].2 {
                        let slice = &dropped[cur..cur + take];
                        let latest = &slice[slice.len() - 1];
                        let keys = slice.iter().map(|r| r.0.clone()).collect();
                        upsert_matched_handoff(
                            matched_handoffs,
                            dec_key,
                            latest.0.clone(),
                            latest.1.clone(),
                            keys,
                        );
                    }
                    cur += take;
                }

                d_idx = cur;
            }

            j = same_ts_end;
        }
    }

    Ok(dropped_matched)
}

fn record_matched_handoffs(
    dec: &ResolutionEntry,
    slice: &[SentCandidate],
    matched_handoffs: &mut MatchedHandoffs,
) {
    let Some(dec_key) = &dec.2 else {
        return;
    };
    let Some(latest) = slice.last() else {
        return;
    };

    let keys = slice.iter().map(|c| c.event_key.clone()).collect();
    upsert_matched_handoff(
        matched_handoffs,
        dec_key,
        latest.event_key.clone(),
        latest.title.clone(),
        keys,
    );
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

        let mut avail_end = c_idx;
        while avail_end < candidates.len() && candidates[avail_end].handoff_ts() <= d_ts {
            avail_end += 1;
        }

        if avail_end > c_idx {
            // Prefer decisions not already paired to a dropped pre-window handoff at the same second.
            let unclaimed: Vec<usize> = (j..same_ts_end)
                .filter(|idx| !dropped_matched.contains(&(key.to_owned(), *idx)))
                .collect();

            if unclaimed.is_empty() {
                record_matched_handoffs(
                    &decisions[same_ts_end - 1],
                    &candidates[c_idx..avail_end],
                    matched_handoffs,
                );
                c_idx = avail_end;
            } else {
                let mut cur = c_idx;
                let count = unclaimed.len();

                for (offset, &dec_idx) in unclaimed.iter().enumerate() {
                    let remaining_avail = avail_end - cur;
                    if remaining_avail == 0 {
                        break;
                    }
                    let take = if count - offset == 1 {
                        remaining_avail
                    } else {
                        1
                    };

                    record_matched_handoffs(
                        &decisions[dec_idx],
                        &candidates[cur..cur + take],
                        matched_handoffs,
                    );
                    cur += take;
                }

                c_idx = cur;
            }
        }

        j = same_ts_end;
    }

    c_idx
}

pub(super) fn read_sent_events(
    conn: &Connection,
    now_unix_secs: i64,
) -> rusqlite::Result<SentReadResult> {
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

    let mut sent_capped = false;
    let mut dropped_id: Option<i64> = None;
    if candidates.len() > SENT_SCAN_LIMIT {
        dropped_id = candidates.pop().map(|c| c.id);
        sent_capped = true;
    }

    let Some(min_created) = candidates.iter().map(|c| c.created_unix_secs).min() else {
        return Ok(SentReadResult::default());
    };
    let (resolved, cutoff_ts) = read_resolution_events(conn, min_created)?;

    // Drop candidates at or below a resolution-scan cutoff so truncated history never reports false unresolved handoffs.
    if let Some(cutoff) = cutoff_ts {
        let before = candidates.len();
        candidates.retain(|c| c.created_unix_secs > cutoff);
        sent_capped = sent_capped || candidates.len() < before;
    }

    let scanned_keys: HashSet<String> = candidates.iter().map(|c| c.event_key.clone()).collect();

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

    let mut by_item: HashMap<&str, (&[ResolutionEntry], Vec<SentCandidate>)> = HashMap::new();
    let mut unresolved = Vec::new();

    for c in candidates {
        if let Some((key, decisions)) = resolved.get_key_value(&c.item_key) {
            by_item
                .entry(key.as_str())
                .or_insert_with(|| (decisions.as_slice(), Vec::new()))
                .1
                .push(c);
        } else {
            unresolved.push(c);
        }
    }

    for (key, (decisions, mut item_candidates)) in by_item {
        item_candidates.sort_by_key(|c| (c.handoff_ts(), c.created_unix_secs, c.id));
        let resolved_count = resolve_item_candidates(
            key,
            &item_candidates,
            decisions,
            &dropped_matched,
            &mut matched_handoffs,
        );
        unresolved.extend(item_candidates.into_iter().skip(resolved_count));
    }

    unresolved.sort_by(|a, b| {
        b.handoff_ts()
            .cmp(&a.handoff_ts())
            .then_with(|| b.id.cmp(&a.id))
    });

    let sent_total = unresolved.len() as i64;
    let sent_stale_total = unresolved
        .iter()
        .filter(|c| now_unix_secs.saturating_sub(c.handoff_ts()) >= LEAD_IDLE_GRACE_SECS)
        .count() as i64;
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
        sent_stale_total,
        sent_capped,
        scanned_keys,
        unresolved_keys,
        matched_handoffs,
    })
}
