//! File-based handoff for Swarm's unified question tool.
//! Each open question owns one `0700` UUIDv7 folder under `<root>/runs/<session>/question/<id>/`.
//! An exclusive `claim` file guarantees at most one owner answer or cancel wins.

use super::{QuestionAnswer, QuestionBatchAnswer, QuestionItem, validate_batch_answer};
use crate::handoff::{
    self, ANSWER_FILE, CLAIM_FILE, ClaimOutcome, Error, REQUEST_FILE, claim_and_publish,
    create_and_publish, optional_file, request_dir,
};
use rusqlite::{Connection, OpenFlags, OptionalExtension, Transaction, TransactionBehavior};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

const KIND: &str = "question";
const STALE_MSG: &str = "swarm: this question expired or was already answered; read it again";

/// On-disk question request created by `swarm mcp` or `swarm ask`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionRequest {
    pub id: String,
    pub agent: String,
    pub pid: u32,
    // Legacy files without a pane cannot be attributed to a registered worker.
    #[serde(default)]
    pub pane: Option<String>,
    pub questions: Vec<QuestionItem>,
}

impl QuestionRequest {
    // The chair may start before its agent row exists (ADR 0131).
    fn may_precede_agent_row(&self) -> bool {
        self.agent == "orchestrator"
    }

    fn require_current(&self, db: &Connection, session: &str) -> Result<(), Error> {
        if self.pane.is_none() && !self.may_precede_agent_row() {
            return Err("swarm: cannot identify the worker pane for this question".into());
        }

        let current =
            crate::store::pane_matches(db, session, &self.agent, self.pane.as_deref(), true)
                .optional()?;
        match current {
            Some(true) => Ok(()),
            None if self.may_precede_agent_row() => Ok(()),
            None => Err(format!("swarm: no agent {} in this session", self.agent).into()),
            Some(false) if self.pane.is_none() => {
                Err("swarm: cannot identify the chair pane for this question".into())
            }
            Some(false) => Err("swarm: this question belongs to a retired pane".into()),
        }
    }

    // Serialize publication of either file with the transaction that swaps the worker pane.
    fn lock_pane<'a>(&self, db: &'a Connection, session: &str) -> Result<Transaction<'a>, Error> {
        let tx = Transaction::new_unchecked(db, TransactionBehavior::Immediate)?;
        self.require_current(&tx, session)?;
        Ok(tx)
    }
}

/// On-disk owner answer or interrupt cancellation.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum AnswerFile {
    Answered { answers: Vec<QuestionAnswer> },
    Cancelled,
}

/// Outcome of polling an open question request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuestionPoll {
    Waiting,
    Answered(Vec<QuestionAnswer>),
    Cancelled,
}

fn stale_error() -> Error {
    STALE_MSG.into()
}

fn require_claim(outcome: ClaimOutcome) -> Result<(), Error> {
    match outcome {
        ClaimOutcome::Claimed => Ok(()),
        ClaimOutcome::AlreadyClaimed => Err(stale_error()),
    }
}

fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = i32::try_from(pid) else {
        return false;
    };
    if pid <= 1 {
        return false;
    }

    // SAFETY: `kill(pid, 0)` checks whether the process exists without delivering a signal.
    let rc = unsafe { libc::kill(pid, 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

/// File a question from this process and retain its origin for polling.
pub fn add_request(
    db: &Connection,
    root: &Path,
    session: &str,
    agent: &str,
    pane: Option<String>,
    questions: Vec<QuestionItem>,
) -> Result<QuestionRequest, Error> {
    let request = QuestionRequest {
        id: uuid::Uuid::now_v7().to_string(),
        agent: agent.to_owned(),
        pid: std::process::id(),
        pane,
        questions,
    };

    let tx = request.lock_pane(db, session)?;
    create_and_publish(root, session, KIND, &request.id, &request)?;
    tx.commit()?;
    Ok(request)
}

fn list_requests(root: &Path, session: &str) -> Result<Vec<QuestionRequest>, Error> {
    handoff::list_requests(root, session, KIND, true, |request: &QuestionRequest| {
        &request.id
    })
}

/// Return the newest unclaimed, live question request per agent in one directory scan.
/// Reaps abandoned requests whose owning process has exited.
pub fn active_by_agent(
    root: &Path,
    session: &str,
) -> Result<HashMap<String, QuestionRequest>, Error> {
    let mut active = HashMap::new();
    let requests = list_requests(root, session)?;
    if requests.is_empty() {
        return Ok(active);
    }

    // Read all current panes once, after the scan. A newer stale file must not hide a live one.
    let db = Connection::open_with_flags(root.join("swarm.db"), OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let panes: HashMap<_, _> = crate::store::agents(&db, session)?
        .into_iter()
        .map(|row| (row.id, row.pane))
        .collect();

    for request in requests {
        if !pid_alive(request.pid) {
            let _ = remove_request(root, session, &request.id);
            continue;
        }
        if active.contains_key(&request.agent) {
            continue;
        }

        let current = match panes.get(&request.agent) {
            Some(pane) => pane.is_some() && pane == &request.pane,
            None => request.may_precede_agent_row(),
        };
        if !current {
            continue;
        }

        let folder = request_dir(root, session, KIND, &request.id)?;
        if optional_file(&folder.join(CLAIM_FILE))?.is_some() {
            continue;
        }

        active.insert(request.agent.clone(), request);
    }

    Ok(active)
}

fn load_live_request(
    root: &Path,
    session: &str,
    agent: &str,
    id: &str,
) -> Result<(PathBuf, QuestionRequest), Error> {
    let folder = request_dir(root, session, KIND, id)?;
    let bytes = optional_file(&folder.join(REQUEST_FILE))?.ok_or_else(stale_error)?;
    let request: QuestionRequest = serde_json::from_slice(&bytes)?;

    if request.id != id || request.agent != agent || !pid_alive(request.pid) {
        return Err(stale_error());
    }

    Ok((folder, request))
}

fn publish_answer(
    db: &Connection,
    session: &str,
    request: &QuestionRequest,
    folder: &Path,
    answers: Vec<QuestionAnswer>,
) -> Result<(), Error> {
    let tx = request.lock_pane(db, session)?;
    require_claim(claim_and_publish(
        folder,
        &AnswerFile::Answered { answers },
    )?)?;
    tx.commit()?;
    Ok(())
}

/// Answer an open question request with a full batch of answers (supports multi-question, MCQ,
/// and typed answers).
pub fn answer_request(
    db: &Connection,
    root: &Path,
    session: &str,
    agent: &str,
    id: &str,
    batch: &QuestionBatchAnswer,
) -> Result<(), Error> {
    let (folder, request) = load_live_request(root, session, agent, id)?;

    validate_batch_answer(&request.questions, batch)?;

    publish_answer(db, session, &request, &folder, batch.answers.clone())
}

/// Answer a single-question single-select request by zero-based choice index (HUD / legacy path).
pub fn answer_single_choice(
    db: &Connection,
    root: &Path,
    session: &str,
    agent: &str,
    id: &str,
    choice: usize,
) -> Result<(), Error> {
    let (folder, request) = load_live_request(root, session, agent, id)?;

    if request.questions.len() != 1 || request.questions[0].multi_select {
        return Err("swarm: this question requires the full batch answer".into());
    }
    let opt = request.questions[0]
        .options
        .get(choice)
        .ok_or_else(|| format!("swarm: the question has no choice {choice}"))?;

    let answers = vec![QuestionAnswer {
        selected: vec![opt.label.clone()],
        text: String::new(),
    }];

    publish_answer(db, session, &request, &folder, answers)
}

/// Answer a single-question request with free-text input (legacy `--text` path).
pub fn answer_single_text(
    db: &Connection,
    root: &Path,
    session: &str,
    agent: &str,
    id: &str,
    text: &str,
) -> Result<(), Error> {
    let (folder, request) = load_live_request(root, session, agent, id)?;

    if request.questions.len() != 1 {
        return Err("swarm: this question requires the full batch answer".into());
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Err("swarm: give text on stdin".into());
    }

    let answers = vec![QuestionAnswer {
        selected: Vec::new(),
        text: trimmed.to_owned(),
    }];

    publish_answer(db, session, &request, &folder, answers)
}

/// Interrupt only the selected pane. A retired ACP child can still close after replacement.
pub fn cancel_for_pane(root: &Path, session: &str, agent: &str, pane: &str) -> Result<(), Error> {
    let mut first_error = None;

    for request in list_requests(root, session)? {
        if request.agent != agent || request.pane.as_deref() != Some(pane) {
            continue;
        }

        let folder = request_dir(root, session, KIND, &request.id)?;
        if let Err(error) = claim_and_publish(&folder, &AnswerFile::Cancelled)
            && first_error.is_none()
        {
            first_error = Some(error);
        }
    }

    match first_error {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

/// Poll for the owner's answer or cancellation.
pub fn poll_request(
    db: &Connection,
    root: &Path,
    session: &str,
    request: &QuestionRequest,
) -> Result<QuestionPoll, Error> {
    let folder = request_dir(root, session, KIND, &request.id)?;
    if optional_file(&folder.join(REQUEST_FILE))?.is_none() {
        return Ok(QuestionPoll::Cancelled);
    }

    // The pane may have changed even after the owner successfully claimed the request.
    let answer = optional_file(&folder.join(ANSWER_FILE))?;
    request.require_current(db, session)?;
    let Some(bytes) = answer else {
        return Ok(QuestionPoll::Waiting);
    };

    let answer: AnswerFile = serde_json::from_slice(&bytes)?;
    Ok(match answer {
        AnswerFile::Answered { answers } => QuestionPoll::Answered(answers),
        AnswerFile::Cancelled => QuestionPoll::Cancelled,
    })
}

/// Remove a completed or aborted question request folder.
pub fn remove_request(root: &Path, session: &str, id: &str) -> Result<(), Error> {
    handoff::remove_request(root, session, KIND, id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::question::QuestionOption;

    #[test]
    fn question_file_handoff_roundtrips_answer_cancel_and_stray_entries() {
        let dir = crate::paths::scratch("question-files").unwrap();
        let session = uuid::Uuid::now_v7().to_string();
        let questions = vec![QuestionItem {
            question: "Pick one".into(),
            header: "Scope".into(),
            options: vec![QuestionOption {
                label: "All".into(),
                description: String::new(),
            }],
            multi_select: false,
        }];

        let db = crate::store::open(&dir.join("swarm.db")).unwrap();
        let request =
            add_request(&db, &dir, &session, "orchestrator", None, questions.clone()).unwrap();
        let id = request.id.clone();

        // A stray non-UUID folder must not hide live question requests.
        std::fs::create_dir_all(dir.join("runs").join(&session).join(KIND).join("stray")).unwrap();
        let by_agent = active_by_agent(&dir, &session).unwrap();
        assert_eq!(by_agent.get("orchestrator").unwrap().id, id);
        assert_eq!(
            poll_request(&db, &dir, &session, &request).unwrap(),
            QuestionPoll::Waiting
        );

        let batch = QuestionBatchAnswer {
            answers: vec![QuestionAnswer {
                selected: vec!["All".into()],
                text: String::new(),
            }],
        };

        // Simulate a failed publish (non-empty dir at answer.json) and verify retry works.
        let folder = request_dir(&dir, &session, KIND, &id).unwrap();
        let blocker = folder.join(ANSWER_FILE);
        std::fs::create_dir_all(blocker.join("nested")).unwrap();
        assert!(answer_request(&db, &dir, &session, "orchestrator", &id, &batch).is_err());
        std::fs::remove_dir_all(&blocker).unwrap();

        answer_request(&db, &dir, &session, "orchestrator", &id, &batch).unwrap();
        assert!(answer_request(&db, &dir, &session, "orchestrator", &id, &batch).is_err());
        assert!(
            !active_by_agent(&dir, &session)
                .unwrap()
                .contains_key("orchestrator")
        );
        assert_eq!(
            poll_request(&db, &dir, &session, &request).unwrap(),
            QuestionPoll::Answered(batch.answers)
        );
        remove_request(&dir, &session, &id).unwrap();

        // Cancel marks waiting requests cancelled and ignores already-claimed ones.
        let cancel = add_request(
            &db,
            &dir,
            &session,
            "orchestrator",
            Some("%1".into()),
            questions,
        )
        .unwrap();

        cancel_for_pane(&dir, &session, "orchestrator", "%1").unwrap();
        assert_eq!(
            poll_request(&db, &dir, &session, &cancel).unwrap(),
            QuestionPoll::Cancelled
        );
        remove_request(&dir, &session, &cancel.id).unwrap();
        drop(db);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
