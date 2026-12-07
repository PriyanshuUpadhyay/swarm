//! The per-run limit on new issues (owner decision of 2026-12-04, m10).

use super::{ActiveRun, Refusal, refuse, unavailable, with_retry_after};
use crate::{read_json, runfile, write_json};
use axum::http::StatusCode;
use std::{
    collections::HashMap,
    io,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};

/// The issues one run may create through the proxy.
const MAX_ISSUES_PER_RUN: u64 = 20;
/// Next to the run file: `runs/<run_id>.issues` holds `{"created": N}`.
const ISSUE_COUNT_EXTENSION: &str = "issues";
const CREATED: &str = "created";
const COUNT_UNAVAILABLE: &str = "swarm proxy: issue count unavailable";

type Pending = Arc<Mutex<HashMap<PathBuf, u64>>>;

#[derive(Default)]
pub(super) struct IssueLimit {
    /// Per count file, the creates that are with Paperclip now. The lock also makes each count
    /// change one at a time, so two creates cannot both take the run's last place.
    pending: Pending,
}

impl IssueLimit {
    /// Take a place for one new issue of the run, or refuse it when the issues that Paperclip made
    /// and the creates still with Paperclip reach the limit. The 429 asks the client to wait until
    /// the run's time limit ends, because the limit is per run and never resets while it lives.
    pub(super) fn reserve(&self, run: &ActiveRun) -> Result<Place, Refusal> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        let path = run.path.with_extension(ISSUE_COUNT_EXTENSION);
        let created = read_count(&path).map_err(|_| unavailable(COUNT_UNAVAILABLE))?;
        let waiting = pending.get(&path).copied().unwrap_or(0);

        if created + waiting >= MAX_ISSUES_PER_RUN {
            let refusal = refuse(
                StatusCode::TOO_MANY_REQUESTS,
                &format!(
                    "swarm proxy: this run has reached its limit of {MAX_ISSUES_PER_RUN} new issues; the limit is per run"
                ),
            );
            return Err(match run.deadline {
                Some(deadline) => with_retry_after(
                    refusal,
                    deadline.saturating_sub(runfile::unix_secs()).max(1),
                ),
                None => refusal,
            });
        }

        *pending.entry(path.clone()).or_default() += 1;
        Ok(Place {
            pending: self.pending.clone(),
            path,
            counted: false,
        })
    }

    /// At a stop, count every create that is still with Paperclip as made, as a call with no
    /// answer counts: the process ends before the answer, and Paperclip may still make the issue.
    pub(super) fn count_pending(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        for (path, waiting) in pending.drain() {
            add_count(&path, waiting);
        }
    }
}

/// One create that is with Paperclip. `made` counts it; a drop gives the place back, so a create
/// that Paperclip refuses, such as one with a forged token, does not use up the run's limit.
pub(super) struct Place {
    pending: Pending,
    path: PathBuf,
    counted: bool,
}

impl Place {
    /// Paperclip made the issue: raise the count file and free the place under one lock.
    pub(super) fn made(mut self) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        // A stop counts and clears every place, and no create takes one after it, so a place whose
        // run has no entry here was counted by the stop.
        if pending.contains_key(&self.path) {
            add_count(&self.path, 1);
            release(&mut pending, &self.path);
        }
        self.counted = true;
    }
}

impl Drop for Place {
    fn drop(&mut self) {
        if !self.counted {
            let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
            release(&mut pending, &self.path);
        }
    }
}

fn release(pending: &mut HashMap<PathBuf, u64>, path: &Path) {
    if let Some(waiting) = pending.get_mut(path) {
        *waiting -= 1;
        if *waiting == 0 {
            pending.remove(path);
        }
    }
}

/// Raise the run's count file by `made`; the caller holds the pending lock.
fn add_count(path: &Path, made: u64) {
    let written = read_count(path)
        .and_then(|created| write_json(path, &serde_json::json!({ CREATED: created + made })));
    if written.is_err() {
        // The issue exists; only the count is short, so the answer stays Paperclip's.
        eprintln!("flow-proxy: {COUNT_UNAVAILABLE}: a made issue was not counted");
    }
}

/// The issues that Paperclip made for the run; no file yet is 0.
fn read_count(path: &Path) -> io::Result<u64> {
    match read_json(path) {
        Ok(count) => count[CREATED]
            .as_u64()
            .ok_or_else(|| io::Error::from(io::ErrorKind::InvalidData)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(error) => Err(error),
    }
}
