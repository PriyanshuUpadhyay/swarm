//! Landing a task (ADR 0135): an agent leaves a request in `<swarm home>/landings/`, and the
//! swarm server, outside the agent's sandbox, merges it into main with Worktrunk.

use super::*;

use std::collections::{HashMap, HashSet, VecDeque};
use std::time::SystemTime;

const SHORT_HASH: usize = 12;

#[derive(serde::Serialize, serde::Deserialize)]
struct LandingRequest {
    #[serde(flatten)]
    task: Task,
    #[serde(default)]
    pr: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skip_review: Option<String>,
}

#[derive(serde::Deserialize)]
struct ReviewTarget {
    #[serde(default)]
    base: String,
    #[serde(default)]
    head: String,
    #[serde(default)]
    patch: bool,
}

fn short_hash(value: &str) -> String {
    value.chars().take(SHORT_HASH).collect()
}

fn with_skip_note(mut output: String, skip_review: &Option<String>) -> String {
    if let Some(reason) = skip_review {
        output.push_str(&format!("\nSkipped review: {reason}"));
    }
    output
}

fn run_mtime(run: &Path) -> SystemTime {
    [run.join("03-verdict.md"), run.join("target.json")]
        .into_iter()
        .filter_map(|file| std::fs::metadata(file).ok()?.modified().ok())
        .max()
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn stale_verdict_input(run: &Path, uses_line: &str, verdict_mtime: SystemTime) -> Option<String> {
    let rest = uses_line.strip_prefix("Uses:")?;
    for token in rest.split(',') {
        let Some((name, _stamp)) = token.trim().split_once('@') else {
            continue;
        };
        if name.is_empty() || name.contains('/') || name.contains("..") {
            continue;
        }
        let ext = if name == "build" { "json" } else { "md" };
        let file = run.join(format!("{name}.{ext}"));
        let Ok(modified) = std::fs::metadata(&file).and_then(|meta| meta.modified()) else {
            return Some(format!("{name}.{ext}"));
        };
        if modified > verdict_mtime {
            return Some(format!("{name}.{ext}"));
        }
    }
    None
}

/// `swarm task land`, agent side: check the task and leave a request for the server. It returns
/// the request and the task's branch.
pub fn request_landing(
    root: &Path,
    cwd: &Path,
    name: Option<&str>,
    skip_review: Option<&str>,
) -> Result<(PathBuf, String), String> {
    request(root, cwd, name, false, skip_review)
}

/// Publish a PR request for the server; the task remains available after it succeeds.
pub fn request_pull_request(
    root: &Path,
    cwd: &Path,
    name: Option<&str>,
    skip_review: Option<&str>,
) -> Result<(PathBuf, String), String> {
    request(root, cwd, name, true, skip_review)
}

fn normalize_skip_review(skip_review: Option<&str>) -> Result<Option<String>, String> {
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

/// Refuse landing unless `tmp/review-check/` holds completed, non-patch `APPROVE` verdict(s)
/// whose newest run per `(base, head)` range reaches current `HEAD` from `default_branch` (either
/// directly or as an approved incremental chain matching `check.md`).
///
/// Trust model: like `swarm task drop --force` (ADR 0173), this guards against unreviewed or stale
/// landings by agents; `tmp/review-check/` and `landings/` remain writable by the agent process.
fn verify_review_approved(path: &Path, default_branch: &str) -> Result<(), String> {
    let head =
        git(path, &["rev-parse", "HEAD"]).ok_or("cannot read HEAD commit for review gate")?;

    let mut valid_bases: Vec<String> = Vec::new();
    let origin_default = format!("origin/{default_branch}");
    for candidate in [
        git(path, &["merge-base", default_branch, "HEAD"]),
        git(path, &["rev-parse", default_branch]),
        git(path, &["merge-base", &origin_default, "HEAD"]),
        git(path, &["rev-parse", &origin_default]),
    ]
    .into_iter()
    .flatten()
    {
        if !candidate.is_empty() && !valid_bases.contains(&candidate) {
            valid_bases.push(candidate);
        }
    }
    if valid_bases.is_empty() {
        return Err(format!(
            "cannot resolve base commit for {default_branch}..HEAD review gate"
        ));
    }

    let checks_dir = path.join("tmp/review-check");
    let mut runs: Vec<(SystemTime, String, PathBuf)> = std::fs::read_dir(&checks_dir)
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

    let mut seen_ranges: HashSet<(String, String)> = HashSet::new();
    let mut approved_edges: HashMap<String, Vec<String>> = HashMap::new();
    let mut head_note: Option<String> = None;
    let mut latest_note: Option<String> = None;

    for (_, run_name, run) in runs {
        let target_path = run.join("target.json");
        let verdict_path = run.join("03-verdict.md");
        if !target_path.is_file() && !verdict_path.is_file() {
            continue;
        }

        let target: ReviewTarget = match std::fs::read_to_string(&target_path)
            .ok()
            .and_then(|text| serde_json::from_str(&text).ok())
        {
            Some(parsed) => parsed,
            None => {
                latest_note.get_or_insert_with(|| format!("{run_name} has no valid target.json"));
                continue;
            }
        };

        let is_head = target.head == head;
        let record_note =
            |msg: String, head_note: &mut Option<String>, latest: &mut Option<String>| {
                if is_head {
                    head_note.get_or_insert_with(|| msg.clone());
                }
                latest.get_or_insert(msg);
            };

        if target.patch {
            record_note(
                format!("{run_name} is a --patch partial review"),
                &mut head_note,
                &mut latest_note,
            );
            continue;
        }

        if target.head.is_empty() || target.base.is_empty() {
            record_note(
                format!("{run_name} has incomplete base/head in target.json"),
                &mut head_note,
                &mut latest_note,
            );
            continue;
        }

        let range_key = (target.base.clone(), target.head.clone());
        if !seen_ranges.insert(range_key) {
            // A newer run for this exact (base, head) already decided its status.
            continue;
        }

        let Ok(verdict_text) = std::fs::read_to_string(&verdict_path) else {
            record_note(
                format!("{run_name} has no 03-verdict.md"),
                &mut head_note,
                &mut latest_note,
            );
            continue;
        };

        let verdict_mtime = std::fs::metadata(&verdict_path)
            .and_then(|meta| meta.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        let mut lines = verdict_text.lines();
        let status_line = lines.next().unwrap_or_default();
        let uses_line = lines.next().unwrap_or_default();
        let verdict_line = lines.next().unwrap_or_default();

        if !status_line.starts_with("Status: done ") {
            record_note(
                format!("{run_name} status is `{status_line}`"),
                &mut head_note,
                &mut latest_note,
            );
            continue;
        }

        if let Some(changed) = stale_verdict_input(&run, uses_line, verdict_mtime) {
            record_note(
                format!("{run_name} verdict is stale ({changed} changed after verdict)"),
                &mut head_note,
                &mut latest_note,
            );
            continue;
        }

        if verdict_line != "Verdict: APPROVE" && !verdict_line.starts_with("Verdict: APPROVE ") {
            record_note(
                format!("{run_name} says `{verdict_line}`"),
                &mut head_note,
                &mut latest_note,
            );
            continue;
        }

        if !is_head {
            let covered = short_hash(&target.head);
            latest_note.get_or_insert_with(|| {
                format!(
                    "{run_name} covers {}, not HEAD {}",
                    if covered.is_empty() {
                        "no head".to_owned()
                    } else {
                        covered
                    },
                    short_hash(&head)
                )
            });
        }

        approved_edges
            .entry(target.base)
            .or_default()
            .push(target.head);
    }

    let mut visited: HashSet<String> = valid_bases.iter().cloned().collect();
    let mut queue: VecDeque<String> = valid_bases.into_iter().collect();
    while let Some(commit) = queue.pop_front() {
        if let Some(next_commits) = approved_edges.get(&commit) {
            for next in next_commits {
                if next == &head {
                    return Ok(());
                }
                if visited.insert(next.clone()) {
                    queue.push_back(next.clone());
                }
            }
        }
    }

    let head_covered_only_partially = approved_edges
        .values()
        .any(|heads| heads.iter().any(|h| h == &head));
    let detail = head_note
        .or_else(|| {
            head_covered_only_partially.then(|| {
                format!("review does not cover the full {default_branch}..HEAD range from base")
            })
        })
        .or(latest_note)
        .unwrap_or_else(|| "no review run found under tmp/review-check/".to_owned());

    Err(format!(
        "landing needs a completed full-range review_check `APPROVE` on HEAD {} ({detail}); run review_check on {default_branch}..HEAD, or ask the owner to pass `--skip-review \"<reason>\"`",
        short_hash(&head)
    ))
}

fn request(
    root: &Path,
    cwd: &Path,
    name: Option<&str>,
    pr: bool,
    skip_review: Option<&str>,
) -> Result<(PathBuf, String), String> {
    let skip_review = normalize_skip_review(skip_review)?;
    let dir = root.join("landings");
    let (_, task) = find_task(root, cwd, name)?;
    let name = request_key(&task.repo, &task.branch, pr);
    let request = dir.join(format!("{name}.json"));

    // A land run again after its wait ran out keeps waiting on the first request, before the
    // checks below, which a landing in progress can change.
    if dir.join(format!("{name}.taking")).exists() {
        return Ok((request, task.branch));
    }

    let path = Path::new(&task.path);
    if !git(path, &["status", "--porcelain"])
        .ok_or("git status failed")?
        .is_empty()
    {
        return Err("commit your changes first; land takes only commits".into());
    }

    let ahead = git(
        path,
        &["rev-list", "--count", &format!("{}..HEAD", task.default)],
    )
    .ok_or("git rev-list failed")?;
    if ahead == "0" {
        // The record stays after a landing, so a land run again after its wait ran out finds the
        // landed branch and the answer; the answer is returned, not deleted.
        if request.with_extension("result.json").exists() {
            return Ok((request, task.branch));
        }
        return Err(format!(
            "{} has no commit that {} lacks, so there is nothing to land; commit first, or run `swarm task drop`",
            task.branch, task.default
        ));
    }

    if skip_review.is_none() {
        verify_review_approved(path, &task.default)?;
    }

    // The record is still here, so an answer left here is from an earlier task of this name, or a
    // failed landing that this run tries again.
    let _ = std::fs::remove_file(request.with_extension("result.json"));
    write_json(
        &request,
        &LandingRequest {
            task: task.clone(),
            pr,
            skip_review,
        },
    )
    .map_err(|error| error.to_string())?;
    Ok((request, task.branch))
}

fn request_key(repo: &str, branch: &str, pr: bool) -> String {
    let key = key(repo, branch);
    if pr { format!("{key}-pr") } else { key }
}

/// The server's answer to one request, once it is there. Reading it removes it.
pub fn take_result(request: &Path) -> Option<serde_json::Value> {
    let file = request.with_extension("result.json");
    let value = serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
    let _ = std::fs::remove_file(file);
    Some(value)
}

/// One pass of the server's landing worker: land each request in turn, under one lock across
/// servers, so two landings never write main at once.
pub fn serve_landings(root: &Path, wt: &Path) {
    let dir = root.join("landings");
    let Ok(entries) = std::fs::read_dir(&dir) else {
        return;
    };
    let mut requests: Vec<PathBuf> = entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| {
            path.extension().is_some_and(|ext| ext == "json")
                && !path.to_string_lossy().ends_with(".result.json")
        })
        .collect();
    requests.sort();
    if requests.is_empty() && takings(&dir).is_empty() {
        return;
    }
    // The OS drops the lock when its server stops, so a stopped server blocks no landing.
    let Ok(lock) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(".lock"))
    else {
        return;
    };
    if lock.try_lock().is_err() {
        return;
    }
    // This server holds the lock, so a `.taking` file is from a server that stopped mid-landing;
    // it goes back in the queue.
    for taking in takings(&dir) {
        if std::fs::rename(&taking, taking.with_extension("json")).is_ok() {
            requests.push(taking.with_extension("json"));
        }
    }
    requests.sort();
    requests.dedup();
    for request in requests {
        let taking = request.with_extension("taking");
        if std::fs::rename(&request, &taking).is_err() {
            continue;
        }
        let answer = match land(root, wt, &taking) {
            Ok((output, next)) => {
                Some(serde_json::json!({"ok": true, "output": output, "next": next}))
            }
            Err(error) => Some(serde_json::json!({"ok": false, "error": error})),
        };
        if let Some(answer) = answer {
            let _ = write_json(&request.with_extension("result.json"), &answer);
        }
        let _ = std::fs::remove_file(&taking);
    }
    std::mem::drop(lock);
}

fn takings(dir: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(dir)
        .map(|entries| {
            entries
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| path.extension().is_some_and(|ext| ext == "taking"))
                .collect()
        })
        .unwrap_or_default()
}

/// The landing's output, and what the agent does next. Code owns this rule (ADR 0151): no landing
/// removes the worktree; the agent asks the owner first.
fn land(root: &Path, wt: &Path, request: &Path) -> Result<(String, String), String> {
    let text = std::fs::read_to_string(request).map_err(|error| error.to_string())?;
    let asked: LandingRequest = serde_json::from_str(&text).map_err(|error| error.to_string())?;

    // Only a chat worktree that swarm recorded lands, and only from its own folder.
    let task = read_record(root, &asked.task.repo, &asked.task.branch)
        .filter(|task| task.path == asked.task.path && task.branch.starts_with(PREFIX))
        .ok_or("no task record matches this request")?;

    // The record is a file an agent can write, so the hub, the target branch, and the task's
    // branch come from git, not from it.
    let path = Path::new(&task.path);
    let hub = hub(path)
        .filter(|hub| hub.common.to_string_lossy() == task.repo)
        .ok_or("the task folder is not in the hub its record names")?;
    if git(path, &["symbolic-ref", "-q", "--short", "HEAD"]).as_deref() != Some(&task.branch) {
        return Err(format!("the task folder is not on {}", task.branch));
    }

    let skip_review = normalize_skip_review(asked.skip_review.as_deref())?;
    if skip_review.is_none() {
        verify_review_approved(path, &hub.default)?;
    }

    let base = fresh_origin_base(&hub.common, &hub.default)?;
    // The server writes the ref hook too, because a sandboxed agent cannot write the hub's hooks.
    let _ = install_hook(&hub);

    if let Some(base) = base {
        let output = if asked.pr {
            origin::pull_request(&task, &hub, &base, skip_review.as_deref())?
        } else {
            origin::land(&task, &hub, wt, &base)?
        };
        return Ok((
            with_skip_note(output, &skip_review),
            next(&task.branch, asked.pr),
        ));
    }

    if asked.pr {
        return Err(
            "this hub has no origin; use `swarm task land --merge` for a local landing".into(),
        );
    }

    let output = run(
        wt,
        path,
        &[
            "merge",
            &hub.default,
            "--no-squash",
            "--no-commit",
            "--no-remove",
            "--format",
            "json",
        ],
        true,
    )?;
    Ok((
        with_skip_note(output, &skip_review),
        next(&task.branch, false),
    ))
}

fn next(branch: &str, pr: bool) -> String {
    if pr {
        "the worktree stays; after the PR merges, ask the owner, and after approval run `swarm task sweep --apply` from another folder of the hub (`swarm task drop` refuses a squash or rebase merge; only the owner can run it with `--force`)".into()
    } else {
        format!(
            "the worktree stays; ask the owner, and after approval run `swarm task drop {branch}`"
        )
    }
}
