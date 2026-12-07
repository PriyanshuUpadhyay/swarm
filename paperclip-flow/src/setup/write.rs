//! The setup panel's one writer of `config.json` and `receiver.json`, under `config.lock`. It
//! sets only the named keys, keeps the rest, and writes nothing when the result is invalid.

use super::SetupError;
use crate::{
    lock::{self, STATE_LOCK_WAIT},
    paperclip::{loopback_origin, path_id},
    receiver_config::TriggerSettings,
    runfile::{Config, MAX_TREE_TASK_LIMIT, MIN_TREE_TASK_LIMIT},
    write_json,
};
use serde_json::{Map, Value};
use std::{io, path::Path, time::Instant};

const LOCK_FILE: &str = "config.lock";

fn update(
    state: &Path,
    file: &str,
    fields: Map<String, Value>,
    validate: impl FnOnce(&Map<String, Value>) -> Result<(), SetupError>,
) -> Result<(), SetupError> {
    std::fs::create_dir_all(state)?;
    let _lock = lock::exclusive(&state.join(LOCK_FILE), Instant::now() + STATE_LOCK_WAIT).map_err(
        |error| match error.kind() {
            io::ErrorKind::TimedOut => SetupError::Busy,
            _ => SetupError::State(error),
        },
    )?;
    let path = state.join(file);
    let mut value = super::object(&path).map_err(|_| {
        SetupError::Invalid(format!("{file} is unreadable; fix or remove it first"))
    })?;
    for (key, field) in fields {
        value.insert(key, field);
    }
    validate(&value)?;
    write_json(&path, &Value::Object(value))?;
    Ok(())
}

fn invalid(field: &str) -> SetupError {
    SetupError::Invalid(format!("invalid {field}"))
}

/// Set `fields` of `config.json`. Each named field is checked; a file with `project_id` must
/// pass `Config`'s own reader. A file without it is setup in progress (`state/runs.md`).
pub fn write_fields(state: &Path, fields: Map<String, Value>) -> Result<(), SetupError> {
    let named: Vec<String> = fields.keys().cloned().collect();
    update(state, "config.json", fields, |config| {
        for key in &named {
            let value = &config[key.as_str()];
            let text = value.as_str().unwrap_or_default();
            let valid = match key.as_str() {
                "paperclip_api_url" | "paperclip_web_url" => loopback_origin(text).is_ok(),
                "agent_api_url" => explicit_loopback(text),
                "company_id" | "project_id" => path_id(text).is_ok(),
                "repo" => super::repo_name(text).as_deref() == Some(text),
                "base_branch" => branch_name(text),
                "tree_task_limit" => value.as_u64().is_some_and(|limit| {
                    (MIN_TREE_TASK_LIMIT..=MAX_TREE_TASK_LIMIT).contains(&limit)
                }),
                _ => true,
            };
            if !valid {
                return Err(invalid(key));
            }
        }
        if config.get("agent_api_url").is_some()
            && config.get("agent_api_url") == config.get("paperclip_api_url")
        {
            return Err(SetupError::Invalid(
                "agent_api_url must differ from the Paperclip address".into(),
            ));
        }

        match Config::from_value(&Value::Object(config.clone())) {
            Ok(_) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(SetupError::Invalid(error.to_string())),
        }
    })
}

/// Set `fields` of `receiver.json`. The rules follow the receiver's own reader
/// (`receiver_config::Config::load`), which owns them; serve builds without the receiver, so this
/// writer checks the same rules on the fields that the panel writes.
pub fn write_receiver(state: &Path, fields: Map<String, Value>) -> Result<(), SetupError> {
    update(state, "receiver.json", fields, |receiver| {
        let mut copy = receiver.clone();
        let trigger = TriggerSettings::take(&mut copy)
            .map_err(|_| SetupError::Invalid("create the agent and routine first".into()))?;
        if path_id(&trigger.routine_trigger_id).is_err()
            || trigger
                .routine_id
                .as_deref()
                .is_some_and(|id| path_id(id).is_err())
            || loopback_origin(&trigger.paperclip_api_url).is_err()
        {
            return Err(invalid("routine settings"));
        }

        let id = |value: &Value| value.as_str().is_some_and(|id| path_id(id).is_ok());
        let ids = |value: &Value| value.as_array().is_some_and(|ids| ids.iter().all(id));
        if let Some(slack) = receiver.get("slack") {
            let channels = &slack["channel_ids"];
            if !id(&slack["workspace_id"])
                || !ids(channels)
                || channels.as_array().is_some_and(Vec::is_empty)
            {
                return Err(invalid("Slack settings"));
            }
        }
        if let Some(linear) = receiver.get("linear") {
            let (closed, canceled) = (&linear["closed_state_ids"], &linear["canceled_state_ids"]);
            let overlap = closed
                .as_array()
                .into_iter()
                .flatten()
                .any(|state| canceled.as_array().is_some_and(|ids| ids.contains(state)));
            if !id(&linear["organization_id"])
                || !id(&linear["team_id"])
                || !id(&linear["trigger_label_id"])
                || !ids(closed)
                || !ids(canceled)
                || overlap
                || !linear["public_host"].as_str().is_none_or(public_host)
            {
                return Err(invalid("Linear settings"));
            }
        }
        Ok(())
    })
}

/// `http://IP:PORT` or `http://localhost:PORT` on a loopback address, with a port that is not 0:
/// flow-proxy's own rule.
fn explicit_loopback(url: &str) -> bool {
    let Ok(address) = loopback_origin(url) else {
        return false;
    };
    let authority = url.trim_start_matches("http://").trim_end_matches('/');
    let explicit =
        authority.parse::<std::net::SocketAddr>().is_ok() || authority.starts_with("localhost:");
    explicit && address.port() != 0
}

/// A git branch name the panel accepts: no space, control character, `..`, or leading `-`.
fn branch_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && !name.starts_with('-')
        && !name.contains("..")
        && !name
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "~^:?*[\\".contains(c))
}

/// A DNS host name such as `flow.example.com`.
pub(crate) fn public_host(host: &str) -> bool {
    host.len() <= 253
        && host.contains('.')
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        })
}
