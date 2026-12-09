//! Review-check landing gate: verifies that `tmp/review-check/` holds completed, non-patch
//! `APPROVE` verdict(s) reaching current `HEAD` from the default branch before `swarm task land`.
//!
//! Trust model: like `swarm task drop --force` (ADR 0173), this guards against unreviewed or stale
//! landings by agents; `tmp/review-check/` and `landings/` remain writable by the agent process.

use super::git;
use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const SHORT_HASH: usize = 12;
const REVIEW_DIR: &str = "tmp/review-check";
const TARGET_FILE: &str = "target.json";
const VERDICT_FILE: &str = "03-verdict.md";

#[derive(serde::Deserialize)]
struct ReviewTarget {
    #[serde(default)]
    base: Option<String>,
    #[serde(default)]
    head: Option<String>,
    #[serde(default)]
    patch: bool,
}

#[derive(Default)]
struct Notes {
    head: Option<String>,
    latest: Option<String>,
}

impl Notes {
    fn record(&mut self, is_head: bool, msg: String) {
        if is_head {
            self.head.get_or_insert_with(|| msg.clone());
        }
        self.latest.get_or_insert(msg);
    }
}

pub(super) fn skip_note(reason: &str) -> String {
    format!("Skipped review: {reason}")
}

pub(super) fn with_skip_note(mut output: String, skip_review: &Option<String>) -> String {
    if let Some(reason) = skip_review {
        output.push('\n');
        output.push_str(&skip_note(reason));
    }
    output
}

pub(super) fn normalize_skip_review(skip_review: Option<&str>) -> Result<Option<String>, String> {
    match skip_review {
        None => Ok(None),
        Some(reason) => {
            let trimmed = reason.trim();
            if trimmed.is_empty() {
                Err("`--skip-review` needs a non-empty reason".into())
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
    }
}

fn short_hash(value: &str) -> String {
    value.chars().take(SHORT_HASH).collect()
}

fn is_verdict(verdict_line: &str, word: &str) -> bool {
    let prefix = format!("Verdict: {word}");
    verdict_line == prefix || verdict_line.starts_with(&format!("{prefix} "))
}

fn is_ancestor(path: &Path, ancestor: &str, descendant: &str) -> bool {
    git(path, &["merge-base", "--is-ancestor", ancestor, descendant]).is_some()
}

fn run_mtime(run: &Path) -> SystemTime {
    [run.join(VERDICT_FILE), run.join(TARGET_FILE)]
        .into_iter()
        .filter_map(|file| std::fs::metadata(file).ok()?.modified().ok())
        .max()
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn uses_file(run: &Path, stem: &str) -> Option<PathBuf> {
    let wanted = OsStr::new(stem);
    std::fs::read_dir(run)
        .ok()?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .find(|file| {
            file.is_file()
                && file.file_stem() == Some(wanted)
                && !matches!(
                    file.extension().and_then(OsStr::to_str),
                    Some("lock" | "tmp")
                )
        })
}

/// Checks whether any input listed on `Uses:` is missing or newer than `03-verdict.md`.
/// Uses file mtime so the Rust gate stays standalone without invoking Python or adding sha1.
pub(super) fn stale_verdict_input(
    run: &Path,
    uses_line: &str,
    verdict_mtime: SystemTime,
) -> Option<String> {
    let rest = uses_line.strip_prefix("Uses:")?;

    for token in rest.split(',') {
        let Some((name, _stamp)) = token.trim().split_once('@') else {
            continue;
        };
        if name.is_empty() || name.contains('/') || name.contains("..") {
            continue;
        }

        let Some(file) = uses_file(run, name) else {
            return Some(name.to_owned());
        };
        let Ok(modified) = std::fs::metadata(&file).and_then(|meta| meta.modified()) else {
            return Some(name.to_owned());
        };
        if modified > verdict_mtime {
            return Some(
                file.file_name()
                    .map(|v| v.to_string_lossy().into_owned())
                    .unwrap_or_else(|| name.to_owned()),
            );
        }
    }

    None
}

fn resolve_default_tips(path: &Path, default_branch: &str) -> Result<Vec<String>, String> {
    let origin_default = format!("origin/{default_branch}");
    let mut tips = Vec::new();
    for commit in [
        git(path, &["rev-parse", default_branch]),
        git(path, &["rev-parse", &origin_default]),
    ]
    .into_iter()
    .flatten()
    {
        if !tips.contains(&commit) {
            tips.push(commit);
        }
    }

    if tips.is_empty() {
        return Err(format!(
            "cannot resolve base commit for {default_branch}..HEAD review gate"
        ));
    }

    Ok(tips)
}

fn is_valid_base(path: &Path, base: &str, head: &str, default_tips: &[String]) -> bool {
    if base == head || is_ancestor(path, head, base) {
        return false;
    }

    default_tips
        .iter()
        .any(|tip| base == tip || is_ancestor(path, base, tip))
}

fn list_runs(checks_dir: &Path) -> Vec<(SystemTime, String, PathBuf)> {
    let mut runs: Vec<(SystemTime, String, PathBuf)> = std::fs::read_dir(checks_dir)
        .ok()
        .into_iter()
        .flatten()
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|dir| dir.is_dir())
        .map(|dir| {
            let name = dir
                .file_name()
                .map(|value| value.to_string_lossy().into_owned())
                .unwrap_or_default();
            (run_mtime(&dir), name, dir)
        })
        .collect();

    runs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
    runs
}

fn evaluate_verdict(run: &Path, run_name: &str, is_head: bool) -> Result<(), String> {
    let verdict_path = run.join(VERDICT_FILE);
    let Ok(verdict_text) = std::fs::read_to_string(&verdict_path) else {
        return Err(format!("{run_name} has no {VERDICT_FILE}"));
    };

    let verdict_mtime = std::fs::metadata(&verdict_path)
        .and_then(|meta| meta.modified())
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let mut lines = verdict_text.lines();
    let status_line = lines.next().unwrap_or_default();
    let uses_line = lines.next().unwrap_or_default();
    let verdict_line = lines.next().unwrap_or_default();

    if !status_line.starts_with("Status: done ") {
        return Err(format!("{run_name} status is `{status_line}`"));
    }

    if let Some(changed) = stale_verdict_input(run, uses_line, verdict_mtime) {
        return Err(format!(
            "{run_name} verdict is stale ({changed} changed after verdict)"
        ));
    }

    // `review_check verdict` rewrites an earlier APPROVE to STALE once a follow-up commit lands,
    // so STALE counts only as an intermediate link in an incremental chain (never for HEAD).
    let approved =
        is_verdict(verdict_line, "APPROVE") || (!is_head && is_verdict(verdict_line, "STALE"));
    if !approved {
        return Err(format!("{run_name} says `{verdict_line}`"));
    }

    Ok(())
}

fn reaches_head(starts: Vec<String>, head: &str, edges: &HashMap<String, Vec<String>>) -> bool {
    let mut visited: HashSet<String> = starts.iter().cloned().collect();
    let mut queue: VecDeque<String> = starts.into_iter().collect();

    while let Some(commit) = queue.pop_front() {
        if let Some(next_commits) = edges.get(&commit) {
            for next in next_commits {
                if next == head {
                    return true;
                }
                if visited.insert(next.clone()) {
                    queue.push_back(next.clone());
                }
            }
        }
    }

    false
}

/// Refuse landing unless `tmp/review-check/` holds completed, non-patch `APPROVE` verdict(s)
/// whose newest run on `HEAD` approves and whose chain reaches `HEAD` from `default_branch`.
pub(super) fn verify_review_approved(path: &Path, default_branch: &str) -> Result<(), String> {
    let head =
        git(path, &["rev-parse", "HEAD"]).ok_or("cannot read HEAD commit for review gate")?;
    let default_tips = resolve_default_tips(path, default_branch)?;
    let runs = list_runs(&path.join(REVIEW_DIR));

    let mut seen_ranges: HashSet<(String, String)> = HashSet::new();
    let mut approved_edges: HashMap<String, Vec<String>> = HashMap::new();
    let mut head_decided: Option<bool> = None;
    let mut full_head_decided: Option<Result<(), String>> = None;
    let mut notes = Notes::default();

    for (_, run_name, run) in runs {
        let target_path = run.join(TARGET_FILE);
        let verdict_path = run.join(VERDICT_FILE);
        if !target_path.is_file() && !verdict_path.is_file() {
            continue;
        }

        let target: ReviewTarget = match std::fs::read_to_string(&target_path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
        {
            Some(parsed) => parsed,
            None => {
                notes
                    .latest
                    .get_or_insert_with(|| format!("{run_name} has no valid {TARGET_FILE}"));
                continue;
            }
        };

        let Some(target_head) = target.head.filter(|value| !value.is_empty()) else {
            notes
                .latest
                .get_or_insert_with(|| format!("{run_name} is a local review with no HEAD commit"));
            continue;
        };

        let is_head = target_head == head;
        if target.patch {
            notes.record(is_head, format!("{run_name} is a --patch partial review"));
            continue;
        }

        let Some(target_base) = target.base.filter(|value| !value.is_empty()) else {
            notes.record(
                is_head,
                format!("{run_name} has incomplete base/head in {TARGET_FILE}"),
            );
            continue;
        };

        if !seen_ranges.insert((target_base.clone(), target_head.clone())) {
            continue;
        }

        let is_full_head = is_head && is_valid_base(path, &target_base, &head, &default_tips);
        if let Err(reason) = evaluate_verdict(&run, &run_name, is_head) {
            if is_head {
                head_decided.get_or_insert(false);
            }
            if is_full_head && full_head_decided.is_none() {
                full_head_decided = Some(Err(reason.clone()));
            }
            notes.record(is_head, reason);
            continue;
        }

        if is_head {
            head_decided.get_or_insert(true);
            if is_full_head {
                full_head_decided.get_or_insert(Ok(()));
            }
        } else {
            notes.latest.get_or_insert_with(|| {
                format!(
                    "{run_name} covers {}, not HEAD {}",
                    short_hash(&target_head),
                    short_hash(&head)
                )
            });
        }

        approved_edges
            .entry(target_base)
            .or_default()
            .push(target_head);
    }

    if head_decided == Some(false) {
        let detail = notes
            .head
            .unwrap_or_else(|| "newest review on HEAD did not approve".to_owned());
        return Err(refusal(&head, default_branch, &detail));
    }

    if let Some(Err(reason)) = full_head_decided {
        return Err(refusal(&head, default_branch, &reason));
    }

    let starts: Vec<String> = approved_edges
        .keys()
        .filter(|base| is_valid_base(path, base, &head, &default_tips))
        .cloned()
        .collect();
    if reaches_head(starts, &head, &approved_edges) {
        return Ok(());
    }

    let head_covered_only_partially = approved_edges
        .values()
        .any(|heads| heads.iter().any(|h| h == &head));
    let detail = notes
        .head
        .or_else(|| {
            head_covered_only_partially.then(|| {
                format!("review does not cover the full {default_branch}..HEAD range from base")
            })
        })
        .or(notes.latest)
        .unwrap_or_else(|| format!("no review run found under {REVIEW_DIR}/"));

    Err(refusal(&head, default_branch, &detail))
}

fn refusal(head: &str, default_branch: &str, detail: &str) -> String {
    format!(
        "landing needs a completed full-range review_check `APPROVE` on HEAD {} ({detail}); run review_check on $(git merge-base {default_branch} HEAD)..HEAD, or ask the owner to pass `--skip-review \"<reason>\"`",
        short_hash(head)
    )
}
