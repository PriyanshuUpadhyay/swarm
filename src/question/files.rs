//! File-based handoff for Swarm's unified question tool (`runs/<session>/question/<id>/`).
//! Mirrors `src/permission/files.rs`: exclusive `O_EXCL` claim ensures one answer wins,
//! atomic `.tmp` + rename publishes complete JSON, and PID checks reap abandoned requests.

use super::*;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

type Error = Box<dyn std::error::Error>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct QuestionRequest {
    pub id: String,
    pub agent: String,
    pub pid: u32,
    pub questions: Vec<QuestionItem>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum QuestionPoll {
    Waiting,
    Answered(QuestionBatchAnswer),
    Cancelled,
}

#[derive(Serialize, Deserialize)]
#[serde(tag = "outcome", rename_all = "lowercase")]
enum AnswerFile {
    Answered { answers: Vec<QuestionAnswer> },
    Cancelled,
}

fn uuid_component(id: &str) -> Result<&str, Error> {
    if uuid::Uuid::parse_str(id)
        .is_ok_and(|uuid| uuid.to_string() == id && uuid.get_version_num() == 7)
    {
        Ok(id)
    } else {
        Err("swarm: bad question request or session id".into())
    }
}

fn requests_dir(root: &Path, session: &str) -> Result<PathBuf, Error> {
    Ok(root
        .join("runs")
        .join(uuid_component(session)?)
        .join("question"))
}

fn request_dir(root: &Path, session: &str, id: &str) -> Result<PathBuf, Error> {
    Ok(requests_dir(root, session)?.join(uuid_component(id)?))
}

fn optional_file(path: &Path) -> Result<Option<Vec<u8>>, Error> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn publish(folder: &Path, name: &str, value: &impl serde::Serialize) -> Result<(), Error> {
    let path = folder.join(format!("{name}.tmp"));
    let mut file = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)?;
    file.write_all(&serde_json::to_vec(value)?)?;
    drop(file);
    fs::rename(path, folder.join(name))?;
    Ok(())
}

fn pid_alive(pid: u32) -> bool {
    let Ok(pid) = libc::pid_t::try_from(pid) else {
        return false;
    };
    if pid <= 1 {
        return false;
    }
    // SAFETY: kill(pid, 0) only probes process existence.
    if unsafe { libc::kill(pid, 0) } == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

pub fn add_request(
    root: &Path,
    session: &str,
    agent: &str,
    pid: u32,
    questions: Vec<QuestionItem>,
) -> Result<String, Error> {
    let id = uuid::Uuid::now_v7().to_string();
    let folder = request_dir(root, session, &id)?;
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&folder)?;
    let request = QuestionRequest {
        id: id.clone(),
        agent: agent.to_owned(),
        pid,
        questions,
    };
    if let Err(error) = publish(&folder, "request.json", &request) {
        let _ = fs::remove_dir_all(&folder);
        return Err(error);
    }
    Ok(id)
}

fn list_requests(root: &Path, session: &str) -> Result<Vec<QuestionRequest>, Error> {
    let entries = match fs::read_dir(requests_dir(root, session)?) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(error.into()),
    };
    let mut requests = Vec::new();
    for entry in entries {
        let entry = entry?;
        match entry.file_type() {
            Ok(kind) if kind.is_dir() => {}
            Ok(_) => continue,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => return Err(error.into()),
        }
        let id = entry.file_name().to_string_lossy().into_owned();
        if uuid_component(&id).is_err() {
            continue;
        }
        let Some(bytes) = optional_file(&entry.path().join("request.json"))? else {
            continue;
        };
        let Ok(request) = serde_json::from_slice::<QuestionRequest>(&bytes) else {
            continue;
        };
        if request.id != id {
            continue;
        }
        requests.push(request);
    }
    requests.sort_by(|a, b| b.id.cmp(&a.id));
    Ok(requests)
}

/// The newest unanswered question waiting for `agent` in `session`, reaping dead-PID requests.
pub fn active_for_agent(
    root: &Path,
    session: &str,
    agent: &str,
) -> Result<Option<QuestionRequest>, Error> {
    for request in list_requests(root, session)? {
        if !pid_alive(request.pid) {
            let _ = remove_request(root, session, &request.id);
            continue;
        }
        if request.agent != agent {
            continue;
        }
        let folder = request_dir(root, session, &request.id)?;
        if optional_file(&folder.join("claim"))?.is_some()
            || optional_file(&folder.join("answer.json"))?.is_some()
        {
            continue;
        }
        return Ok(Some(request));
    }
    Ok(None)
}

fn stale_error() -> Error {
    "swarm: this question was already answered or cancelled; read it again".into()
}

/// Publish a validated batch answer for `id`.
pub fn answer_request(
    root: &Path,
    session: &str,
    agent: &str,
    id: &str,
    batch: &QuestionBatchAnswer,
) -> Result<(), Error> {
    let folder = request_dir(root, session, id)?;
    let bytes = optional_file(&folder.join("request.json"))?.ok_or_else(stale_error)?;
    let request: QuestionRequest = serde_json::from_slice(&bytes)?;
    if request.id != id || request.agent != agent || !pid_alive(request.pid) {
        return Err(stale_error());
    }
    validate_batch_answer(&request.questions, batch)?;
    claim_and_publish(
        &folder,
        &AnswerFile::Answered {
            answers: batch.answers.clone(),
        },
    )
}

/// Answer a single-question single-choice request by 0-based choice index (used by macOS HUD / CLI).
pub fn answer_single_choice(
    root: &Path,
    session: &str,
    agent: &str,
    id: &str,
    choice: usize,
) -> Result<(), Error> {
    let folder = request_dir(root, session, id)?;
    let bytes = optional_file(&folder.join("request.json"))?.ok_or_else(stale_error)?;
    let request: QuestionRequest = serde_json::from_slice(&bytes)?;
    if request.id != id || request.agent != agent || !pid_alive(request.pid) {
        return Err(stale_error());
    }
    if request.questions.len() != 1 || request.questions[0].multi_select {
        return Err("swarm: this question requires the full answer payload".into());
    }
    let option = request.questions[0]
        .options
        .get(choice)
        .ok_or_else(|| format!("swarm: the question has no choice {choice}"))?;
    let batch = QuestionBatchAnswer {
        answers: vec![QuestionAnswer {
            selected: vec![option.label.clone()],
            text: String::new(),
        }],
    };
    claim_and_publish(
        &folder,
        &AnswerFile::Answered {
            answers: batch.answers,
        },
    )
}

/// Answer a single-question request with typed text (used by `--text`).
pub fn answer_single_text(
    root: &Path,
    session: &str,
    agent: &str,
    id: &str,
    text: &str,
) -> Result<(), Error> {
    let folder = request_dir(root, session, id)?;
    let bytes = optional_file(&folder.join("request.json"))?.ok_or_else(stale_error)?;
    let request: QuestionRequest = serde_json::from_slice(&bytes)?;
    if request.id != id || request.agent != agent || !pid_alive(request.pid) {
        return Err(stale_error());
    }
    if request.questions.len() != 1 {
        return Err("swarm: multi-question prompt requires --answers JSON".into());
    }
    let text = text.trim();
    if text.is_empty() {
        return Err("swarm: answer text cannot be empty".into());
    }
    let batch = QuestionBatchAnswer {
        answers: vec![QuestionAnswer {
            selected: Vec::new(),
            text: text.to_owned(),
        }],
    };
    claim_and_publish(
        &folder,
        &AnswerFile::Answered {
            answers: batch.answers,
        },
    )
}

/// Cancel every pending question for `agent` in `session` (e.g., on `swarm interrupt`).
pub fn cancel_for_agent(root: &Path, session: &str, agent: &str) -> Result<(), Error> {
    for request in list_requests(root, session)? {
        if request.agent != agent {
            continue;
        }
        let folder = request_dir(root, session, &request.id)?;
        let _ = claim_and_publish(&folder, &AnswerFile::Cancelled);
    }
    Ok(())
}

fn claim_and_publish(folder: &Path, answer: &AnswerFile) -> Result<(), Error> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(folder.join("claim"))
        .map_err(|error| {
            if matches!(
                error.kind(),
                std::io::ErrorKind::AlreadyExists | std::io::ErrorKind::NotFound
            ) {
                stale_error()
            } else {
                error.into()
            }
        })?;
    publish(folder, "answer.json", answer)?;
    Ok(())
}

/// Poll for the owner's answer or cancellation.
pub fn poll_request(root: &Path, session: &str, id: &str) -> Result<QuestionPoll, Error> {
    let folder = request_dir(root, session, id)?;
    if optional_file(&folder.join("request.json"))?.is_none() {
        return Ok(QuestionPoll::Cancelled);
    }
    let Some(bytes) = optional_file(&folder.join("answer.json"))? else {
        return Ok(QuestionPoll::Waiting);
    };
    let parsed: AnswerFile = serde_json::from_slice(&bytes)?;
    Ok(match parsed {
        AnswerFile::Answered { answers } => QuestionPoll::Answered(QuestionBatchAnswer { answers }),
        AnswerFile::Cancelled => QuestionPoll::Cancelled,
    })
}

pub fn remove_request(root: &Path, session: &str, id: &str) -> Result<(), Error> {
    let folder = request_dir(root, session, id)?;
    match fs::remove_dir_all(folder) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn request_answer_claim_and_cancel_lifecycle() {
        let root = crate::paths::scratch("question-files").unwrap();
        let session = uuid::Uuid::now_v7().to_string();
        let pid = std::process::id();
        let questions = parse_questions_args(&json!({
            "questions": [
                {"question": "Pick one", "options": ["One", "Two"]},
                {"question": "Notes?"}
            ]
        }))
        .unwrap();

        let id = add_request(&root, &session, "orchestrator", pid, questions).unwrap();
        let active = active_for_agent(&root, &session, "orchestrator")
            .unwrap()
            .unwrap();
        assert_eq!(active.id, id);
        assert_eq!(
            poll_request(&root, &session, &id).unwrap(),
            QuestionPoll::Waiting
        );

        let batch = QuestionBatchAnswer {
            answers: vec![
                QuestionAnswer {
                    selected: vec!["Two".into()],
                    text: String::new(),
                },
                QuestionAnswer {
                    selected: Vec::new(),
                    text: "looks good".into(),
                },
            ],
        };
        answer_request(&root, &session, "orchestrator", &id, &batch).unwrap();
        // Second answer is refused by the exclusive claim.
        assert!(answer_request(&root, &session, "orchestrator", &id, &batch).is_err());
        // Active lookup skips claimed requests immediately.
        assert!(
            active_for_agent(&root, &session, "orchestrator")
                .unwrap()
                .is_none()
        );
        assert_eq!(
            poll_request(&root, &session, &id).unwrap(),
            QuestionPoll::Answered(batch)
        );
        remove_request(&root, &session, &id).unwrap();

        // Cancel unblocks waiting caller.
        let single = parse_questions_args(&json!({"question": "Go?"})).unwrap();
        let id2 = add_request(&root, &session, "orchestrator", pid, single).unwrap();
        cancel_for_agent(&root, &session, "orchestrator").unwrap();
        assert_eq!(
            poll_request(&root, &session, &id2).unwrap(),
            QuestionPoll::Cancelled
        );
        let _ = fs::remove_dir_all(root);
    }
}
