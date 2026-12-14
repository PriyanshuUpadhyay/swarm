//! Delivered handoff pairing and Lead decision resolution for `/api/flow`.

use super::db::{NON_SEEDED_THREADS, PAGE_LIMIT, QueueTime, queue_row_json};
use super::db_decisions::{
    LEAD_FOLLOWUP_PREFIX, LEAD_NOTIFY_PREFIX, LEAD_SKIP_PREFIX, ResolutionEntry, ResolutionMap,
    lead_decision_sql_filter, read_resolution_events,
};
use rusqlite::Connection;
use serde_json::Value;
use std::collections::{HashMap, HashSet};

pub(super) const SENT_SCAN_LIMIT: usize = 500;
const BOUNDARY_BACKFILL_LIMIT: i64 = 50;
const LEAD_IDLE_GRACE_SECS: i64 = 30;

pub(super) struct MatchedHandoff {
    pub(super) latest_key: String,
    pub(super) title: String,
    pub(super) intake_keys: Vec<String>,
}

pub(super) type MatchedHandoffs = HashMap<String, MatchedHandoff>;

struct HandoffMeta {
    event_key: String,
    title: String,
    created_unix_secs: i64,
    delivered_unix_secs: Option<i64>,
    intake_rowid: Option<i64>,
}

impl HandoffMeta {
    fn handoff_ts(&self) -> i64 {
        self.delivered_unix_secs.unwrap_or(self.created_unix_secs)
    }

    fn is_stale(&self, now_unix_secs: i64) -> bool {
        now_unix_secs.saturating_sub(self.handoff_ts()) >= LEAD_IDLE_GRACE_SECS
    }

    fn eligible_for(&self, dec: &ResolutionEntry) -> bool {
        let ts = self.handoff_ts();
        ts < dec.0 || (ts == dec.0 && self.intake_rowid.is_none_or(|r| r <= dec.1))
    }
}

struct SentCandidate {
    id: i64,
    item_key: String,
    source: String,
    status: String,
    meta: HandoffMeta,
}

#[derive(Default)]
pub(super) struct SentReadResult {
    pub(super) sent_events: Vec<Value>,
    pub(super) sent_total: i64,
    pub(super) sent_stale_total: i64,
    pub(super) sent_capped: bool,
    pub(super) unresolved_keys: HashSet<String>,
    pub(super) matched_handoffs: MatchedHandoffs,
}

pub(super) struct SentResolutionKeys {
    pub(super) scanned_keys: HashSet<String>,
    pub(super) unresolved_keys: HashSet<String>,
}

#[derive(Default)]
struct ResolvedSent {
    unresolved: Vec<SentCandidate>,
    sent_capped: bool,
    scanned_keys: HashSet<String>,
    matched_handoffs: MatchedHandoffs,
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

fn record_matched_handoffs<T>(
    dec: &ResolutionEntry,
    slice: &[T],
    meta_of: impl Fn(&T) -> &HandoffMeta,
    matched_handoffs: &mut MatchedHandoffs,
) {
    let Some(dec_key) = &dec.2 else {
        return;
    };
    let Some(latest) = slice.last().map(&meta_of) else {
        return;
    };

    let keys = slice.iter().map(|h| meta_of(h).event_key.clone()).collect();
    upsert_matched_handoff(
        matched_handoffs,
        dec_key,
        latest.event_key.clone(),
        latest.title.clone(),
        keys,
    );
}

/// Pair chronologically ordered handoffs with decisions for one item.
/// A decision at (T, rowid) supersedes all earlier eligible handoffs while keeping later
/// deliveries (including same-second intakes inserted after the decision) unresolved.
fn pair_handoffs<T>(
    handoffs: &[T],
    meta_of: impl Fn(&T) -> &HandoffMeta,
    decisions: &[ResolutionEntry],
    skip_decision: impl Fn(usize) -> bool,
    mut on_match: impl FnMut(usize, &[T]),
) -> usize {
    let mut cur = 0usize;
    let mut j = 0usize;

    while j < decisions.len() && cur < handoffs.len() {
        let d_ts = decisions[j].0;
        let mut same_ts_end = j + 1;
        while same_ts_end < decisions.len() && decisions[same_ts_end].0 == d_ts {
            same_ts_end += 1;
        }

        let active: Vec<usize> = (j..same_ts_end).filter(|&i| !skip_decision(i)).collect();
        let fallback = [same_ts_end - 1];
        let targets: &[usize] = if active.is_empty() {
            &fallback
        } else {
            &active
        };

        let count = targets.len();
        for (offset, &dec_idx) in targets.iter().enumerate() {
            let mut avail_end = cur;
            while avail_end < handoffs.len()
                && meta_of(&handoffs[avail_end]).eligible_for(&decisions[dec_idx])
            {
                avail_end += 1;
            }

            let remaining_avail = avail_end - cur;
            if remaining_avail == 0 {
                continue;
            }

            let take = if count - offset == 1 {
                remaining_avail
            } else {
                1
            };

            on_match(dec_idx, &handoffs[cur..cur + take]);
            cur += take;
        }

        j = same_ts_end;
    }

    cur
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
                .and_modify(|ts| *ts = (*ts).min(c.meta.created_unix_secs))
                .or_insert(c.meta.created_unix_secs);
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
        "SELECT q.event_key, q.title, q.created_unix_secs, q.delivered_unix_secs, e.rowid \
         FROM lead_queue q \
         LEFT JOIN events e ON e.event_key = q.event_key \
         WHERE q.status = 'delivered' AND q.item_key = ?1 AND q.id <= ?2 \
           AND COALESCE(q.delivered_unix_secs, q.created_unix_secs) > ?3 \
         ORDER BY COALESCE(q.delivered_unix_secs, q.created_unix_secs) ASC, \
                  COALESCE(e.rowid, 0) ASC, q.created_unix_secs ASC, q.id ASC LIMIT ?4",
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
                    Ok(HandoffMeta {
                        event_key: r.get(0)?,
                        title: r.get(1)?,
                        created_unix_secs: r.get(2)?,
                        delivered_unix_secs: r.get(3)?,
                        intake_rowid: r.get(4)?,
                    })
                },
            )?
            .collect::<rusqlite::Result<Vec<_>>>()?;

        pair_handoffs(
            &dropped,
            |h| h,
            list,
            |_| false,
            |dec_idx, slice| {
                dropped_matched.insert((key.to_owned(), dec_idx));
                record_matched_handoffs(&list[dec_idx], slice, |h| h, matched_handoffs);
            },
        );
    }

    Ok(dropped_matched)
}

fn resolve_sent_candidates(conn: &Connection) -> rusqlite::Result<ResolvedSent> {
    // Fetch SENT_SCAN_LIMIT + 1 delivered rows via idx_lead_queue_status_id(status, id) so overflow sets sent_capped.
    let mut stmt = conn.prepare(
        "SELECT q.id, q.event_key, q.item_key, q.source, q.title, q.status, \
                q.created_unix_secs, q.delivered_unix_secs, e.rowid \
         FROM lead_queue q \
         LEFT JOIN events e ON e.event_key = q.event_key \
         WHERE q.status = 'delivered' ORDER BY q.id DESC LIMIT ?1",
    )?;

    let mut candidates = stmt
        .query_map([(SENT_SCAN_LIMIT + 1) as i64], |row| {
            Ok(SentCandidate {
                id: row.get(0)?,
                item_key: row.get(2)?,
                source: row.get(3)?,
                status: row.get(5)?,
                meta: HandoffMeta {
                    event_key: row.get(1)?,
                    title: row.get(4)?,
                    created_unix_secs: row.get(6)?,
                    delivered_unix_secs: row.get(7)?,
                    intake_rowid: row.get(8)?,
                },
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    let mut sent_capped = false;
    let mut dropped_id: Option<i64> = None;
    if candidates.len() > SENT_SCAN_LIMIT {
        dropped_id = candidates.pop().map(|c| c.id);
        sent_capped = true;
    }

    let Some(min_created) = candidates.iter().map(|c| c.meta.created_unix_secs).min() else {
        return Ok(ResolvedSent::default());
    };
    let (resolved, cutoff_ts) = read_resolution_events(conn, min_created)?;

    // Drop candidates at or below a resolution-scan cutoff so truncated history never reports false unresolved handoffs.
    if let Some(cutoff) = cutoff_ts {
        let before = candidates.len();
        candidates.retain(|c| c.meta.created_unix_secs > cutoff);
        sent_capped = sent_capped || candidates.len() < before;
    }

    let scanned_keys: HashSet<String> = candidates
        .iter()
        .map(|c| c.meta.event_key.clone())
        .collect();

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
        item_candidates.sort_by_key(|c| {
            (
                c.meta.handoff_ts(),
                c.meta.intake_rowid.unwrap_or(i64::MIN),
                c.meta.created_unix_secs,
                c.id,
            )
        });

        let resolved_count = pair_handoffs(
            &item_candidates,
            |c| &c.meta,
            decisions,
            |idx| dropped_matched.contains(&(key.to_owned(), idx)),
            |dec_idx, slice| {
                record_matched_handoffs(
                    &decisions[dec_idx],
                    slice,
                    |c| &c.meta,
                    &mut matched_handoffs,
                );
            },
        );
        unresolved.extend(item_candidates.into_iter().skip(resolved_count));
    }

    Ok(ResolvedSent {
        unresolved,
        sent_capped,
        scanned_keys,
        matched_handoffs,
    })
}

pub(super) fn read_sent_resolution_keys(conn: &Connection) -> rusqlite::Result<SentResolutionKeys> {
    let resolved = resolve_sent_candidates(conn)?;
    let unresolved_keys = resolved
        .unresolved
        .into_iter()
        .map(|c| c.meta.event_key)
        .collect();

    Ok(SentResolutionKeys {
        scanned_keys: resolved.scanned_keys,
        unresolved_keys,
    })
}

pub(super) fn read_sent_events(
    conn: &Connection,
    now_unix_secs: i64,
) -> rusqlite::Result<SentReadResult> {
    let mut resolved = resolve_sent_candidates(conn)?;

    resolved.unresolved.sort_by(|a, b| {
        b.meta
            .handoff_ts()
            .cmp(&a.meta.handoff_ts())
            .then_with(|| b.id.cmp(&a.id))
    });

    let sent_total = resolved.unresolved.len() as i64;
    let sent_stale_total = resolved
        .unresolved
        .iter()
        .filter(|c| c.meta.is_stale(now_unix_secs))
        .count() as i64;
    let unresolved_keys: HashSet<String> = resolved
        .unresolved
        .iter()
        .map(|c| c.meta.event_key.clone())
        .collect();

    let sent_events = resolved
        .unresolved
        .into_iter()
        .take(PAGE_LIMIT)
        .map(|c| {
            let stale = c.meta.is_stale(now_unix_secs);
            queue_row_json(
                &c.meta.event_key,
                &c.item_key,
                &c.source,
                &c.meta.title,
                &c.status,
                c.meta.created_unix_secs,
                QueueTime::Delivered {
                    ts: c.meta.delivered_unix_secs,
                    stale,
                },
            )
        })
        .collect();

    Ok(SentReadResult {
        sent_events,
        sent_total,
        sent_stale_total,
        sent_capped: resolved.sent_capped,
        unresolved_keys,
        matched_handoffs: resolved.matched_handoffs,
    })
}
