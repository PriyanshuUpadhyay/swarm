//! "Start again": cancel the issue of a settled run in Paperclip and make a new issue with the
//! same task, cancel first (`phase0/step3-restart.md`, "API call sequence that works"). The
//! record `restarts/<run_id>.json` makes a repeat after a crash use the same idempotency key.

use crate::{
    lock::STATE_LOCK_WAIT,
    needs::{self, RESTARTABLE, RESTARTED_ISSUE_ID, RESTARTED_ISSUE_KEY},
    paperclip::{Client, Response, issue, path_id},
    paperclip_auth::BOARD_KEY,
    read_json,
    runfile::{self, Config, iso_unix_secs, unix_secs},
    write_json,
};
use serde_json::{Value, json};
use std::{
    fmt, fs, io,
    path::{Path, PathBuf},
    time::Instant,
};

const FOLDER: &str = "restarts";
/// Paperclip's heartbeat run statuses of a run that has not ended.
const LIVE_RUN: [&str; 3] = ["queued", "scheduled_retry", "running"];
/// Paperclip's largest page of an agent's runs, newest first by `createdAt`
/// (HEARTBEAT_RUN_LIST_MAX_LIMIT); the list has no further page and no issue filter.
const RUNS_LIMIT: usize = 1000;
const CANCELLED: &str = "cancelled";

pub struct Restarted {
    pub new_issue_key: String,
    /// The comment on the old issue failed; the restart itself is done.
    pub comment_failed: bool,
}

#[derive(Debug)]
pub enum RestartError {
    /// No open restartable entry of a settled run has this run ID.
    NotFound,
    /// Paperclip has not blocked the old issue yet.
    NotBlockedYet,
    /// A run of the old issue is still live in Paperclip.
    RunLive,
    /// The old issue is outside the Flow project.
    WrongProject,
    /// The agent's newest page of runs is full and all of them are newer than the old issue, so
    /// it cannot prove that no run of the issue is live.
    TooManyRuns,
    /// A Paperclip read or write failed; nothing after that step ran.
    Paperclip(String),
    LockTimeout,
    State(io::Error),
}

impl fmt::Display for RestartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotFound => f.write_str("no stopped or failed run with this ID waits for you"),
            Self::NotBlockedYet => f.write_str(
                "Paperclip has not blocked the task yet; try again when the run has ended",
            ),
            Self::RunLive => f.write_str("a run of this task is still live in Paperclip"),
            Self::WrongProject => f.write_str("the task is not in the Flow project"),
            Self::TooManyRuns => f.write_str(
                "the agent has more runs since this task than Paperclip lists, so no live run can be ruled out",
            ),
            Self::Paperclip(step) => f.write_str(step),
            Self::LockTimeout => f.write_str("Needs-you is busy; try again"),
            Self::State(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for RestartError {}

impl From<io::Error> for RestartError {
    fn from(error: io::Error) -> Self {
        if error.kind() == io::ErrorKind::TimedOut {
            Self::LockTimeout
        } else {
            Self::State(error)
        }
    }
}

/// Why an agent's newest runs cannot prove whether a run of an issue is live.
#[derive(Debug, PartialEq)]
enum Unproven {
    /// Not a list, or a time that does not read.
    Unreadable,
    /// A full page whose oldest run is not older than the issue.
    FullPage,
}

/// Whether `runs`, an agent's newest runs, hold a live run of the issue `old`. A run of the
/// issue is never older than the issue, so a full page that reaches past it holds all of them.
fn old_run_live(runs: &Value, old: &str, issue_created: &Value) -> Result<bool, Unproven> {
    let runs = runs.as_array().ok_or(Unproven::Unreadable)?;
    if runs.len() >= RUNS_LIMIT {
        let created = |time: &Value| time.as_str().and_then(iso_unix_secs);

        // `None` sorts first, so one unreadable time makes `oldest` `None`.
        let oldest = runs
            .iter()
            .map(|run| created(&run["createdAt"]))
            .min()
            .flatten();
        let (Some(oldest), Some(issue)) = (oldest, created(issue_created)) else {
            return Err(Unproven::Unreadable);
        };
        if oldest >= issue {
            return Err(Unproven::FullPage);
        }
    }

    let of_old = |run: &Value| {
        let context = &run["contextSnapshot"];
        [&run["issueId"], &context["issueId"], &context["taskId"]]
            .iter()
            .any(|id| **id == old)
    };
    Ok(runs
        .iter()
        .any(|run| of_old(run) && LIVE_RUN.iter().any(|status| run["status"] == *status)))
}

fn record_path(state: &Path, run_id: &str) -> PathBuf {
    state.join(FOLDER).join(format!("{run_id}.json"))
}

/// What `intent` found: a restart to carry out, or one that an earlier try finished.
enum Plan {
    Resume(Intent),
    Done(Restarted),
}

struct Intent {
    entry_id: String,
    old_issue_id: String,
    old_issue_key: Option<String>,
    record: Value,
    /// A record existed before this call: this is a repeat.
    repeat: bool,
}

pub fn start_again(
    state: &Path,
    run_id: &str,
    deadline: Instant,
) -> Result<Restarted, RestartError> {
    path_id(run_id).map_err(|_| RestartError::NotFound)?;
    let mut intent = match intent(state, run_id)? {
        Plan::Resume(intent) => intent,
        Plan::Done(done) => return Ok(done),
    };

    let config = Config::read(state)?;
    let (Some(url), Some(company)) = (config.paperclip_api_url, config.company_id) else {
        return Err(RestartError::Paperclip(
            "Paperclip is not set up in config.json".into(),
        ));
    };
    let company = path_id(&company)?.to_owned();

    let client = match Client::for_mode(&url, BOARD_KEY, deadline) {
        Ok(Some(client)) => client,
        Ok(None) => {
            return Err(RestartError::Paperclip(
                "the Paperclip board key is not in Keychain".into(),
            ));
        }
        Err(_) => return Err(RestartError::Paperclip("Paperclip does not answer".into())),
    };
    let old = intent.old_issue_id.clone();
    let name = intent.old_issue_key.clone().unwrap_or_else(|| old.clone());
    let failed = |step: &str| RestartError::Paperclip(format!("{step} {name} failed in Paperclip"));

    // 1. The old issue: in the Flow company and project, blocked (or cancelled by an earlier try).
    let task = client
        .read_issue_until(&old, deadline)
        .map_err(|_| failed("Reading"))?;
    if task["projectId"] != config.project_id.as_str() || task["companyId"] != company.as_str() {
        return Err(RestartError::WrongProject);
    }
    let status = task[issue::STATUS].as_str().unwrap_or_default();
    if !(status == issue::BLOCKED || intent.repeat && status == CANCELLED) {
        return Err(RestartError::NotBlockedYet);
    }

    // The cancel clears the assignee, so a repeat takes it from the record.
    let assignee = match task["assigneeAgentId"].as_str() {
        Some(agent) => {
            let agent = path_id(agent)?.to_owned();
            if intent.record["assignee_agent_id"] != agent.as_str() {
                intent.record["assignee_agent_id"] = agent.clone().into();
                write_json(&record_path(state, run_id), &intent.record)?;
            }
            agent
        }

        None => match intent.record["assignee_agent_id"].as_str() {
            Some(agent) => path_id(agent)?.to_owned(),
            None => {
                return Err(RestartError::Paperclip(format!(
                    "{name} has no agent in Paperclip"
                )));
            }
        },
    };

    // 2. No live run of the old issue: a cancel would cancel it too.
    let path =
        format!("/api/companies/{company}/heartbeat-runs?agentId={assignee}&limit={RUNS_LIMIT}");
    let runs = client
        .request_until("GET", &path, None, &[], deadline)
        .and_then(Response::require_success)
        .map_err(|_| failed("Reading the runs of"))?;
    match old_run_live(&runs, &old, &task["createdAt"]) {
        Ok(false) => (),
        Ok(true) => return Err(RestartError::RunLive),
        Err(Unproven::FullPage) => return Err(RestartError::TooManyRuns),
        Err(Unproven::Unreadable) => return Err(failed("Reading the runs of")),
    }

    // 3. Cancel first, and confirm it: a create next to an open old issue would be deduplicated.
    let cancelled = client.request_until(
        "PATCH",
        &format!("/api/issues/{old}"),
        Some(&json!({(issue::STATUS): CANCELLED, "assigneeAgentId": null})),
        &[],
        deadline,
    );
    if !cancelled.is_ok_and(|answer| {
        (200..300).contains(&answer.status) && answer.body[issue::STATUS] == CANCELLED
    }) {
        return Err(failed("Cancelling"));
    }

    // 4. The new issue, with the key of this restart.
    let created = client
        .request_until(
            "POST",
            &format!("/api/companies/{company}/issues"),
            Some(&json!({
                "title": task["title"], "description": task["description"],
                "projectId": task["projectId"], "parentId": task["parentId"],
                "assigneeAgentId": assignee, (issue::STATUS): issue::TODO,
                "idempotencyKey": intent.record["idempotency_key"],
            })),
            &[],
            deadline,
        )
        .map_err(|_| failed("Making the new task for"))?;

    let new_issue_id = created.body["id"].as_str().unwrap_or_default().to_owned();
    let made = match created.status {
        201 => true,
        200 => created.body["deduplicationReason"] == "idempotency_key",
        _ => false,
    };
    if !made || new_issue_id == old || path_id(&new_issue_id).is_err() {
        let reason = if created.body["deduplicationReason"] == "recent_open_title" {
            format!("Paperclip returned an open task with the title of {name}; nothing was made")
        } else {
            format!("Making the new task for {name} failed in Paperclip")
        };
        return Err(RestartError::Paperclip(reason));
    }

    let new_issue_key = created.body["identifier"]
        .as_str()
        .unwrap_or(&new_issue_id)
        .to_owned();

    // 5. Record the new issue, and close the old entry with it.
    intent.record["new_issue_id"] = new_issue_id.clone().into();
    intent.record["new_issue_key"] = new_issue_key.clone().into();
    write_json(&record_path(state, run_id), &intent.record)?;
    mark(state, &intent.entry_id, &new_issue_id, &new_issue_key)?;

    // 6. A link for a reader in Paperclip; a failure here is only reported.
    let comment = client.request_until(
        "POST",
        &format!("/api/issues/{old}/comments"),
        Some(&json!({
            (issue::COMMENT_BODY):
                format!("Started again as {new_issue_key} by swarm (old run {run_id}).")
        })),
        &[],
        deadline,
    );

    Ok(Restarted {
        new_issue_key,
        comment_failed: !comment.is_ok_and(|answer| (200..300).contains(&answer.status)),
    })
}

/// Under the Needs-you lock: the open restartable entry of a settled `run_id`, and its restart
/// record, written now if it is new. `Plan::Done` when an earlier try already made the issue.
fn intent(state: &Path, run_id: &str) -> Result<Plan, RestartError> {
    let deadline = Instant::now() + STATE_LOCK_WAIT;
    let lock = needs::lock_state(state, deadline)?;
    let entry = needs::read_entries(state)?.into_iter().find(|entry| {
        entry.run_id == run_id && entry.is_open() && RESTARTABLE.contains(&entry.kind.as_str())
    });
    let Some(entry) = entry.filter(|entry| !entry.issue_id.is_empty()) else {
        return Err(RestartError::NotFound);
    };
    if runfile::read_settled(&runfile::path(state, run_id)?)?.is_none() {
        return Err(RestartError::NotFound);
    }
    path_id(&entry.issue_id).map_err(|_| RestartError::NotFound)?;

    let path = record_path(state, run_id);
    let (record, repeat) = match read_json(&path) {
        Ok(record) => (record, true),
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            let record = json!({
                "old_issue_id": entry.issue_id, "old_issue_key": entry.issue_key,
                "idempotency_key": format!("flow-restart:{}:{run_id}", entry.issue_id),
                "at_unix_secs": unix_secs(), "assignee_agent_id": null,
                "new_issue_id": null, "new_issue_key": null,
            });
            fs::create_dir_all(state.join(FOLDER))?;
            write_json(&path, &record)?;
            (record, false)
        }

        Err(error) => return Err(error.into()),
    };

    if let (Some(id), Some(key)) = (
        record["new_issue_id"].as_str(),
        record["new_issue_key"].as_str(),
    ) {
        drop(lock);
        mark(state, &entry.id, id, key)?;
        return Ok(Plan::Done(Restarted {
            new_issue_key: key.to_owned(),
            comment_failed: false,
        }));
    }

    Ok(Plan::Resume(Intent {
        entry_id: entry.id,
        old_issue_id: entry.issue_id,
        old_issue_key: entry.issue_key,
        record,
        repeat,
    }))
}

fn mark(state: &Path, entry_id: &str, id: &str, key: &str) -> io::Result<()> {
    needs::update_open(
        state,
        entry_id,
        Instant::now() + STATE_LOCK_WAIT,
        |entry, extra| {
            extra.insert(RESTARTED_ISSUE_ID.into(), id.into());
            extra.insert(RESTARTED_ISSUE_KEY.into(), key.into());
            entry.handled_unix_secs = Some(unix_secs());
            true
        },
    )
    .map(drop)
}

#[cfg(test)]
mod tests {
    use super::Unproven;
    use serde_json::{Value, json};

    #[test]
    fn a_full_page_of_runs_proves_only_when_it_reaches_past_the_issue() {
        let issue_created = json!("2026-12-08T10:00:00.000Z");
        let page = |oldest: &str| {
            let mut runs =
                vec![json!({"status": "succeeded", "createdAt": "2026-12-08T11:00:00Z"}); 999];
            runs.push(json!({"status": "succeeded", "createdAt": oldest}));
            Value::from(runs)
        };

        assert_eq!(
            super::old_run_live(&page("2026-12-08T09:59:59Z"), "i", &issue_created),
            Ok(false)
        );
        assert_eq!(
            super::old_run_live(&page("2026-12-08T10:00:00Z"), "i", &issue_created),
            Err(Unproven::FullPage)
        );
        assert_eq!(
            super::old_run_live(&page("not a time"), "i", &issue_created),
            Err(Unproven::Unreadable)
        );
        let live = json!([{"contextSnapshot": {"taskId": "i"}, "status": "scheduled_retry"}]);
        assert_eq!(super::old_run_live(&live, "i", &Value::Null), Ok(true));
    }
}
