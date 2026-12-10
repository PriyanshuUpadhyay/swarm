//! Landing and dropping a task (ADR 0135): an agent leaves a request in `<swarm home>/landings/`
//! or `<swarm home>/drops/`, and the swarm server, outside the agent's sandbox, runs Worktrunk.

use super::*;
use review_gate::{normalize_skip_review, verify_review_approved, with_skip_note};

#[derive(serde::Serialize, serde::Deserialize)]
struct LandingRequest {
    #[serde(flatten)]
    task: Task,
    #[serde(default)]
    pr: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    skip_review: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    head: Option<String>,
}

const LANDINGS_DIR: &str = "landings";
const DROPS_DIR: &str = "drops";
const REQUEST_EXT: &str = "json";
const TAKING_EXT: &str = "taking";
const RESULT_EXT: &str = "result.json";
const LOCK_FILE: &str = ".lock";

/// Kept in `<swarm home>/drops/` so an older server never mistakes a drop for a landing, carries
/// requester identity for ownership checks, and has no `force` field (ADR 0173).
#[derive(serde::Serialize, serde::Deserialize)]
struct DropRequest {
    #[serde(flatten)]
    task: Task,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requester_session: Option<String>,
    requester_cwd: String,
}

fn queue_paths(root: &Path, queue_dir: &str, name: &str) -> (PathBuf, PathBuf) {
    let dir = root.join(queue_dir);
    (
        dir.join(format!("{name}.{REQUEST_EXT}")),
        dir.join(format!("{name}.{TAKING_EXT}")),
    )
}

fn result_path(request: &Path) -> PathBuf {
    request.with_extension(RESULT_EXT)
}

#[derive(serde::Serialize, serde::Deserialize)]
struct RequesterMeta {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    requester_session: Option<String>,
}

#[derive(serde::Serialize)]
struct DropAnswer {
    ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    dropped: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    error: Option<String>,
    #[serde(flatten)]
    requester: RequesterMeta,
}

/// Queue file paths `(request, taking, result)` for one task in `<swarm home>/drops/`.
pub fn drop_paths(root: &Path, repo: &str, branch: &str) -> (PathBuf, PathBuf, PathBuf) {
    let (request, taking) = queue_paths(root, DROPS_DIR, &key(repo, branch));
    let result = result_path(&request);
    (request, taking, result)
}

/// Reads `requester_session` from a `.taking` or `.result.json` file.
/// Outer `None` means the file could not be read or parsed; `Some(None)` means no session was set.
fn read_requester_session(path: &Path) -> Option<Option<String>> {
    let meta: RequesterMeta = serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()?;
    let session = meta.requester_session.filter(|id| !id.is_empty());
    Some(session)
}

/// True when `caller_session` matches the `requester_session` stored on an in-flight `.taking`
/// request or finished `.result.json` answer.
fn matches_retry_owner(taking: &Path, result: &Path, caller_session: Option<&str>) -> bool {
    let caller = caller_session.filter(|id| !id.is_empty());
    let recorded = read_requester_session(taking).or_else(|| read_requester_session(result));
    match recorded {
        Some(Some(expected)) => caller == Some(expected.as_str()),
        Some(None) => caller.is_none(),
        None => false,
    }
}

fn not_own_task(branch: &str) -> String {
    format!("an agent shell can only drop its own task; ask the owner to drop {branch}")
}

/// True when the caller owns `task`: either its `SWARM_SESSION_ID` matches `task.session` or its
/// working directory lies inside `task.path`.
fn owns_task(task: &Task, session: Option<&str>, cwd: &Path) -> bool {
    let same_session = session
        .filter(|id| !id.is_empty())
        .is_some_and(|id| task.session.as_deref() == Some(id));
    let in_worktree =
        resolve(Path::new("/"), cwd).starts_with(resolve(Path::new("/"), Path::new(&task.path)));
    same_session || in_worktree
}

/// True when `git status --porcelain` holds anything other than untracked `tmp/` scratch, so
/// pre-existing chats in repos without `/tmp/` in `.gitignore` can still land after `review_check`.
fn has_dirty_changes(status: &str) -> bool {
    let prefix = format!("{SCRATCH}/");
    status.lines().any(|line| {
        !line.is_empty()
            && !matches!(
                line.strip_prefix("?? "),
                Some(path) if path == SCRATCH || path.starts_with(&prefix)
            )
    })
}

pub(super) fn check_server_review(
    path: &Path,
    default_branch: &str,
    skip_review: Option<&str>,
    requested_head: Option<&str>,
) -> Result<Option<String>, String> {
    let skip_review = normalize_skip_review(skip_review)?;
    if skip_review.is_some() {
        let current_head =
            git(path, &["rev-parse", "HEAD"]).ok_or("cannot read HEAD commit for review gate")?;
        if requested_head != Some(current_head.as_str()) {
            return Err(
                "HEAD moved after `--skip-review` was requested; ask the owner to re-run with `--skip-review` on the current HEAD"
                    .into(),
            );
        }
        return Ok(skip_review);
    }

    verify_review_approved(path, default_branch)?;
    Ok(None)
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

fn request(
    root: &Path,
    cwd: &Path,
    name: Option<&str>,
    pr: bool,
    skip_review: Option<&str>,
) -> Result<(PathBuf, String), String> {
    let skip_review = normalize_skip_review(skip_review)?;
    let (_, task) = find_task(root, cwd, name)?;
    let (request, taking) = queue_paths(
        root,
        LANDINGS_DIR,
        &request_key(&task.repo, &task.branch, pr),
    );

    // A land run again after its wait ran out keeps waiting on the first request, before the
    // checks below, which a landing in progress can change.
    if taking.exists() {
        return Ok((request, task.branch));
    }

    let path = Path::new(&task.path);
    let status = git(path, &["status", "--porcelain"]).ok_or("git status failed")?;
    if has_dirty_changes(&status) {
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
        if result_path(&request).exists() {
            return Ok((request, task.branch));
        }
        return Err(format!(
            "{} has no commit that {} lacks, so there is nothing to land; commit first, or run `swarm task drop`",
            task.branch, task.default
        ));
    }

    let head = git(path, &["rev-parse", "HEAD"]).ok_or("cannot read HEAD commit")?;
    if skip_review.is_none() {
        verify_review_approved(path, &task.default)?;
    }

    // The record is still here, so an answer left here is from an earlier task of this name, or a
    // failed landing that this run tries again.
    let _ = std::fs::remove_file(result_path(&request));
    write_json(
        &request,
        &LandingRequest {
            task: task.clone(),
            pr,
            skip_review,
            head: Some(head),
        },
    )
    .map_err(|error| error.to_string())?;
    Ok((request, task.branch))
}

/// `swarm task drop`, agent side: verify ownership, validate the task, and leave a request in
/// `<swarm home>/drops/` for the unsandboxed server to remove the worktree and its record.
pub fn request_drop(
    root: &Path,
    cwd: &Path,
    name: Option<&str>,
    session: Option<&str>,
) -> Result<(PathBuf, String), String> {
    let (hub, task) = match find_task(root, cwd, name) {
        Ok(found) => found,
        Err(error) => {
            // A retry after a CLI wait timeout may arrive after the server removed the record
            // while `.taking` or `.result.json` still carries the answer.
            if let Some(name) = name
                && let Some(hub) = hub(cwd)
            {
                let branch = branch_name(name);
                let (request, taking, result) =
                    drop_paths(root, &hub.common.to_string_lossy(), &branch);

                if taking.exists() || result.exists() {
                    if !matches_retry_owner(&taking, &result, session) {
                        return Err(not_own_task(&branch));
                    }
                    return Ok((request, branch));
                }
            }

            return Err(error);
        }
    };

    let (request, taking, result) = drop_paths(root, &task.repo, &task.branch);
    let owned = owns_task(&task, session, cwd);
    if taking.exists() {
        if !owned && !matches_retry_owner(&taking, &result, session) {
            return Err(not_own_task(&task.branch));
        }
        return Ok((request, task.branch));
    }

    if !owned {
        return Err(not_own_task(&task.branch));
    }

    validate_drop(&hub, &task, DropCaller::Server)?;

    let _ = std::fs::remove_file(&result);
    let payload = DropRequest {
        task: task.clone(),
        requester_session: session.map(str::to_owned),
        requester_cwd: resolve(Path::new("/"), cwd).to_string_lossy().into_owned(),
    };
    write_json(&request, &payload).map_err(|error| error.to_string())?;
    Ok((request, task.branch))
}

fn request_key(repo: &str, branch: &str, pr: bool) -> String {
    let key = key(repo, branch);
    if pr { format!("{key}-pr") } else { key }
}

/// The server's answer to one request, once it is there. Reading it removes it.
pub fn take_result(request: &Path) -> Option<serde_json::Value> {
    let file = result_path(request);
    let value = serde_json::from_str(&std::fs::read_to_string(&file).ok()?).ok()?;
    let _ = std::fs::remove_file(file);
    Some(value)
}

/// True while a swarm server holds the shared task queue lock (`landings/.lock`).
pub fn server_busy(root: &Path) -> bool {
    let Ok(lock) = std::fs::OpenOptions::new()
        .write(true)
        .open(root.join(LANDINGS_DIR).join(LOCK_FILE))
    else {
        return false;
    };
    matches!(lock.try_lock(), Err(std::fs::TryLockError::WouldBlock))
}

fn files_in(dir: &Path, keep: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| keep(path))
        .collect()
}

fn pending_requests(dir: &Path) -> Vec<PathBuf> {
    let result_suffix = format!(".{RESULT_EXT}");
    let mut requests = files_in(dir, |path| {
        path.extension().is_some_and(|ext| ext == REQUEST_EXT)
            && !path.to_string_lossy().ends_with(&result_suffix)
    });
    requests.sort();
    requests
}

fn serve_queue(dir: &Path, mut handle: impl FnMut(&Path) -> serde_json::Value) {
    let mut requests = pending_requests(dir);

    // This server holds the lock, so a `.taking` file is from a server that stopped mid-request;
    // it goes back in the queue.
    for taking in takings(dir) {
        let queued = taking.with_extension(REQUEST_EXT);
        if std::fs::rename(&taking, &queued).is_ok() {
            requests.push(queued);
        }
    }

    requests.sort();
    requests.dedup();

    for request in requests {
        let taking = request.with_extension(TAKING_EXT);
        if std::fs::rename(&request, &taking).is_err() {
            continue;
        }
        let answer = handle(&taking);
        let _ = write_json(&result_path(&request), &answer);
        let _ = std::fs::remove_file(&taking);
    }
}

/// One pass of the server's task worker: process drops then landings in turn, under one lock
/// across servers, so queued server operations never race on the same hub and fast drops drain
/// first.
pub fn serve_landings(root: &Path, wt: &Path) {
    let landings = root.join(LANDINGS_DIR);
    let drops = root.join(DROPS_DIR);

    let has_work = |dir: &Path| !pending_requests(dir).is_empty() || !takings(dir).is_empty();
    if !has_work(&drops) && !has_work(&landings) {
        return;
    }

    if std::fs::create_dir_all(&landings).is_err() {
        return;
    }

    // The OS drops the lock when its server stops, so a stopped server blocks no request.
    let Ok(lock) = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(landings.join(LOCK_FILE))
    else {
        return;
    };
    if lock.try_lock().is_err() {
        return;
    }

    serve_queue(&drops, |taking| serve_drop(root, wt, taking));

    serve_queue(&landings, |taking| match land(root, wt, taking) {
        Ok((output, next)) => serde_json::json!({"ok": true, "output": output, "next": next}),
        Err(error) => serde_json::json!({"ok": false, "error": error}),
    });

    std::mem::drop(lock);
}

fn serve_drop(root: &Path, wt: &Path, request: &Path) -> serde_json::Value {
    let parsed: Result<DropRequest, String> = std::fs::read_to_string(request)
        .map_err(|error| error.to_string())
        .and_then(|text| serde_json::from_str(&text).map_err(|error| error.to_string()));

    let (requester_session, outcome) = match parsed {
        Ok(asked) => {
            let session = asked.requester_session.clone();
            (session, execute_drop_request(root, wt, asked))
        }
        Err(error) => (None, Err(error)),
    };

    let answer = match outcome {
        Ok(task) => DropAnswer {
            ok: true,
            dropped: Some(task.branch),
            path: Some(task.path),
            error: None,
            requester: RequesterMeta { requester_session },
        },
        Err(error) => DropAnswer {
            ok: false,
            dropped: None,
            path: None,
            error: Some(error),
            requester: RequesterMeta { requester_session },
        },
    };

    serde_json::to_value(answer)
        .unwrap_or_else(|error| serde_json::json!({"ok": false, "error": error.to_string()}))
}

fn execute_drop_request(root: &Path, wt: &Path, asked: DropRequest) -> Result<Task, String> {
    let task = read_record(root, &asked.task.repo, &asked.task.branch)
        .ok_or("no task record matches this request")?;
    if task != asked.task {
        return Err("the task record no longer matches this request".into());
    }

    // Honest-agent ownership check (`drops/` is agent-writable like `landings/`); data-loss guards
    // (`force = false`, `open_asks`, `unlanded`) are enforced against git and disk below.
    if !owns_task(
        &task,
        asked.requester_session.as_deref(),
        Path::new(&asked.requester_cwd),
    ) {
        return Err(not_own_task(&task.branch));
    }

    let hub = hub(Path::new(&task.repo))
        .filter(|hub| hub.common.to_string_lossy() == task.repo)
        .ok_or("the task record does not point to a valid worktree hub")?;

    execute_drop(root, wt, &hub, &task, DropCaller::Server)
}

fn takings(dir: &Path) -> Vec<PathBuf> {
    files_in(dir, |path| {
        path.extension().is_some_and(|ext| ext == TAKING_EXT)
    })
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
    let hub = worktree_on_branch(path, Path::new(&task.repo), &task.branch)?;

    let skip_review = check_server_review(
        path,
        &hub.default,
        asked.skip_review.as_deref(),
        asked.head.as_deref(),
    )?;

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
