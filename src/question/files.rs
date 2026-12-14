//! File-based handoff for Swarm's unified question tool.
//! Each open question owns one `0700` UUIDv7 folder under `<root>/runs/<session>/question/<id>/`.
//! An exclusive `claim` file guarantees at most one owner answer or cancel wins.

use super::{QuestionAnswer, QuestionBatchAnswer, QuestionItem, validate_batch_answer};
use crate::handoff::{
    self, ANSWER_FILE, CLAIM_FILE, ClaimOutcome, Error, REQUEST_FILE, claim_and_publish,
    create_and_publish, optional_file, request_dir,
};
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
    pub questions: Vec<QuestionItem>,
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

/// File a new question request for `(session, agent)` owned by `pid` and return its UUIDv7 id.
pub fn add_request(
    root: &Path,
    session: &str,
    agent: &str,
    pid: u32,
    questions: Vec<QuestionItem>,
) -> Result<String, Error> {
    let id = uuid::Uuid::now_v7().to_string();
    let request = QuestionRequest {
        id: id.clone(),
        agent: agent.to_owned(),
        pid,
        questions,
    };

    create_and_publish(root, session, KIND, &id, &request)?;
    Ok(id)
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
    collect_active(root, session, true)
}

/// Read the cards without reaping requests from a snapshot GET.
pub fn pending_prompts(
    root: &Path,
    session: &str,
) -> Result<HashMap<String, crate::screen::Prompt>, Error> {
    Ok(collect_active(root, session, false)?
        .into_iter()
        .map(|(agent, request)| (agent, super::to_prompt(&request)))
        .collect())
}

fn collect_active(
    root: &Path,
    session: &str,
    reap: bool,
) -> Result<HashMap<String, QuestionRequest>, Error> {
    let mut active = HashMap::new();

    for request in list_requests(root, session)? {
        if !pid_alive(request.pid) {
            if reap {
                let _ = remove_request(root, session, &request.id);
            }
            continue;
        }
        if active.contains_key(&request.agent) {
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

/// Answer an open question request with a full batch of answers (supports multi-question, MCQ,
/// and typed answers).
pub fn answer_request(
    root: &Path,
    session: &str,
    agent: &str,
    id: &str,
    batch: &QuestionBatchAnswer,
) -> Result<(), Error> {
    let (folder, request) = load_live_request(root, session, agent, id)?;

    validate_batch_answer(&request.questions, batch)?;

    require_claim(claim_and_publish(
        &folder,
        &AnswerFile::Answered {
            answers: batch.answers.clone(),
        },
    )?)
}

/// Answer a single-question single-select request by zero-based choice index (HUD / legacy path).
pub fn answer_single_choice(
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

    require_claim(claim_and_publish(
        &folder,
        &AnswerFile::Answered { answers },
    )?)
}

/// Answer a single-question request with free-text input (legacy `--text` path).
pub fn answer_single_text(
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

    require_claim(claim_and_publish(
        &folder,
        &AnswerFile::Answered { answers },
    )?)
}

/// Cancel all open questions for `(session, agent)`, e.g. on `swarm interrupt`.
pub fn cancel_for_agent(root: &Path, session: &str, agent: &str) -> Result<(), Error> {
    let mut first_error = None;

    for request in list_requests(root, session)? {
        if request.agent != agent {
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
pub fn poll_request(root: &Path, session: &str, id: &str) -> Result<QuestionPoll, Error> {
    let folder = request_dir(root, session, KIND, id)?;
    if optional_file(&folder.join(REQUEST_FILE))?.is_none() {
        return Ok(QuestionPoll::Cancelled);
    }

    let Some(bytes) = optional_file(&folder.join(ANSWER_FILE))? else {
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

        let id = add_request(
            &dir,
            &session,
            "orchestrator",
            std::process::id(),
            questions.clone(),
        )
        .unwrap();

        // A stray non-UUID folder must not hide live question requests.
        std::fs::create_dir_all(dir.join("runs").join(&session).join(KIND).join("stray")).unwrap();
        let by_agent = active_by_agent(&dir, &session).unwrap();
        assert_eq!(by_agent.get("orchestrator").unwrap().id, id);
        assert_eq!(
            poll_request(&dir, &session, &id).unwrap(),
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
        assert!(answer_request(&dir, &session, "orchestrator", &id, &batch).is_err());
        std::fs::remove_dir_all(&blocker).unwrap();

        answer_request(&dir, &session, "orchestrator", &id, &batch).unwrap();
        assert!(answer_request(&dir, &session, "orchestrator", &id, &batch).is_err());
        assert!(
            !active_by_agent(&dir, &session)
                .unwrap()
                .contains_key("orchestrator")
        );
        assert_eq!(
            poll_request(&dir, &session, &id).unwrap(),
            QuestionPoll::Answered(batch.answers)
        );
        remove_request(&dir, &session, &id).unwrap();

        // Cancel marks waiting requests cancelled and ignores already-claimed ones.
        let cancel_id = add_request(
            &dir,
            &session,
            "orchestrator",
            std::process::id(),
            questions,
        )
        .unwrap();
        cancel_for_agent(&dir, &session, "orchestrator").unwrap();
        assert_eq!(
            poll_request(&dir, &session, &cancel_id).unwrap(),
            QuestionPoll::Cancelled
        );
        remove_request(&dir, &session, &cancel_id).unwrap();
    }
}
