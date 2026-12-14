//! Each request owns one short-lived folder. An exclusive claim chooses exactly one answer.

use super::*;
use crate::handoff::{
    self, ANSWER_FILE, ClaimOutcome, Error, REQUEST_FILE, claim_and_publish, create_and_publish,
    optional_file, request_dir,
};
use std::{fs, path::Path};

const KIND: &str = "permission";
const DELIVERED_FILE: &str = "delivered.json";

#[derive(serde::Serialize, serde::Deserialize)]
pub struct PermissionRequest {
    pub id: String,
    pub agent: String,
    pub payload: Value,
    pub expires_at_ms: i64,
}

pub enum PermissionPoll {
    Waiting,
    Decision(Value),
    Closed,
}

pub fn add_permission_request(
    root: &Path,
    session: &str,
    agent: &str,
    payload: &Value,
    expires_at_ms: i64,
) -> Result<String, Error> {
    let id = uuid::Uuid::now_v7().to_string();
    let request = PermissionRequest {
        id: id.clone(),
        agent: agent.to_string(),
        payload: payload.clone(),
        expires_at_ms,
    };

    create_and_publish(root, session, KIND, &id, &request)?;
    Ok(id)
}

fn requests(root: &Path, session: &str) -> Result<Vec<PermissionRequest>, Error> {
    handoff::list_requests(root, session, KIND, false, |request: &PermissionRequest| {
        &request.id
    })
}

/// A delivered receipt stops a second answer while the old screen is still visible. More than
/// one matching live hook is ambiguous and must not select a hidden request.
pub fn permission_for_prompt(
    root: &Path,
    session: &str,
    agent: &str,
    prompt: &crate::screen::Prompt,
    now_ms: i64,
) -> Result<Option<PermissionRequest>, Error> {
    let mut active = None;
    let mut delivered = None;

    for request in requests(root, session)? {
        if request.expires_at_ms <= now_ms {
            remove_permission_request(root, session, &request.id)?;
            continue;
        }
        if request.agent != agent || !matches_prompt(&request.payload, prompt) {
            continue;
        }

        let folder = request_dir(root, session, KIND, &request.id)?;
        if optional_file(&folder.join(DELIVERED_FILE))?.is_some() {
            if delivered.is_none() {
                delivered = Some(request);
            }
        } else if active.is_some() {
            // Two waiting hooks match the same dialog, so no hook can take the decision. The
            // answer goes as the dialog's keys, and Claude then answers its own hooks.
            return Ok(None);
        } else {
            active = Some(request);
        }
    }

    Ok(active.or(delivered))
}

fn expired() -> Error {
    "swarm: this permission request expired or was already answered; read it again".into()
}

/// The claim is O_EXCL. The answer appears through rename only after all of its JSON is written.
/// A key-only choice publishes null, so the hook leaves Claude's dialog in control.
pub fn answer_permission_request(
    root: &Path,
    session: &str,
    agent: &str,
    id: &str,
    decision: Option<&Value>,
    now_ms: i64,
) -> Result<(), Error> {
    let folder = request_dir(root, session, KIND, id)?;
    let bytes = optional_file(&folder.join(REQUEST_FILE))?.ok_or_else(expired)?;
    let request: PermissionRequest = serde_json::from_slice(&bytes)?;

    if request.id != id || request.agent != agent || request.expires_at_ms <= now_ms {
        return Err(expired());
    }

    match claim_and_publish(&folder, &decision)? {
        ClaimOutcome::Claimed => Ok(()),
        ClaimOutcome::AlreadyClaimed => Err(expired()),
    }
}

pub fn poll_permission_request(
    root: &Path,
    session: &str,
    id: &str,
    now_ms: i64,
) -> Result<PermissionPoll, Error> {
    let folder = request_dir(root, session, KIND, id)?;
    let Some(bytes) = optional_file(&folder.join(REQUEST_FILE))? else {
        return Ok(PermissionPoll::Closed);
    };

    let request: PermissionRequest = serde_json::from_slice(&bytes)?;
    if request.id != id {
        return Err("swarm: permission request identity changed".into());
    }
    if request.expires_at_ms <= now_ms {
        remove_permission_request(root, session, id)?;
        return Ok(PermissionPoll::Closed);
    }

    if optional_file(&folder.join(DELIVERED_FILE))?.is_some() {
        return Ok(PermissionPoll::Closed);
    }
    let Some(bytes) = optional_file(&folder.join(ANSWER_FILE))? else {
        return Ok(PermissionPoll::Waiting);
    };

    let decision: Option<Value> = serde_json::from_slice(&bytes)?;
    match fs::rename(folder.join(ANSWER_FILE), folder.join(DELIVERED_FILE)) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(PermissionPoll::Closed);
        }
        Err(error) => return Err(error.into()),
    }

    Ok(match decision {
        Some(decision) => PermissionPoll::Decision(decision),
        None => PermissionPoll::Closed,
    })
}

pub fn remove_permission_request(root: &Path, session: &str, id: &str) -> Result<(), Error> {
    handoff::remove_request(root, session, KIND, id)
}

/// A terminal answer does not cancel Claude's running hook. Its completion event ends the wait.
pub fn close_permission_requests(
    root: &Path,
    session: &str,
    agent: &str,
    payload: &Value,
    now_ms: i64,
) -> Result<(), Error> {
    for request in requests(root, session)? {
        let finished = match payload["hook_event_name"].as_str() {
            Some("Stop" | "StopFailure" | "UserPromptSubmit") => true,
            Some("PostToolUse") => {
                request.payload["tool_name"] == payload["tool_name"]
                    && request.payload["tool_input"] == payload["tool_input"]
            }
            _ => false,
        };

        // A delayed StopFailure from a retired Claude session cannot close its successor's dialog.
        let same_session = request.payload["session_id"] == payload["session_id"];
        if request.expires_at_ms <= now_ms || (request.agent == agent && same_session && finished) {
            remove_permission_request(root, session, &request.id)?;
        }
    }

    Ok(())
}
