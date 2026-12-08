//! The setup panel's one writer of `config.json` and `receiver.json`, under `config.lock`. It
//! sets only the named keys, keeps the rest, and writes nothing when the result is invalid.

use super::{SetupError, clone::branch_name};
use crate::{
    lock::{self, STATE_LOCK_WAIT},
    paperclip::{explicit_loopback_origin, listen_origin, loopback_origin, path_id},
    receiver_config::{TriggerSettings, linear_valid, slack_valid, source},
    runfile::{ASK_FIRST_DEADLINE_SECS, Config, MAX_TREE_TASK_LIMIT, MIN_TREE_TASK_LIMIT},
    write_json,
};
use serde_json::{Map, Value};
use std::{io, path::Path, time::Instant};

const LOCK_FILE: &str = "config.lock";

/// Merge `fields` into `file`, check the result with `validate`, run `commit` (such as a Keychain
/// store that may only follow valid fields), and write the file.
fn update(
    state: &Path,
    file: &str,
    fields: Map<String, Value>,
    validate: impl FnOnce(&Map<String, Value>) -> Result<(), SetupError>,
    commit: impl FnOnce() -> Result<(), SetupError>,
) -> Result<(), SetupError> {
    std::fs::create_dir_all(state)?;
    let _lock = lock::exclusive(&state.join(LOCK_FILE), Instant::now() + STATE_LOCK_WAIT)
        .map_err(super::lock_error)?;

    let path = state.join(file);
    let mut value = super::object(&path).map_err(|_| {
        SetupError::Invalid(format!("{file} is unreadable; fix or remove it first"))
    })?;
    value.extend(fields);

    validate(&value)?;
    commit()?;
    write_json(&path, &Value::Object(value))?;
    Ok(())
}

/// The refusal of `field`; a limit names its range, which the page does not repeat.
fn invalid(field: &str) -> SetupError {
    let range = match field {
        "tree_task_limit" => Some(MIN_TREE_TASK_LIMIT..=MAX_TREE_TASK_LIMIT),
        "ask_first_deadline_secs" => Some(ASK_FIRST_DEADLINE_SECS),
        _ => None,
    };
    SetupError::Invalid(match range {
        Some(range) => format!(
            "invalid {field}: give a whole number from {} to {}",
            range.start(),
            range.end()
        ),
        None => format!("invalid {field}"),
    })
}

/// Whether the `config.json` field `key` holds a value that its readers take.
pub(crate) fn config_field(key: &str, value: &Value, deadline: Instant) -> bool {
    let text = value.as_str().unwrap_or_default();
    let within =
        |range: std::ops::RangeInclusive<u64>| value.as_u64().is_some_and(|n| range.contains(&n));

    match key {
        // flow-proxy's upstream needs an explicit port.
        "paperclip_api_url" => explicit_loopback_origin(text).is_some(),
        "paperclip_web_url" => loopback_origin(text).is_ok(),
        "agent_api_url" => listen_origin(text).is_some(),
        "company_id" | "project_id" => path_id(text).is_ok(),
        "repo" => super::repo_name(text).as_deref() == Some(text),
        "base_branch" => branch_name(text, deadline),
        "tree_task_limit" => within(MIN_TREE_TASK_LIMIT..=MAX_TREE_TASK_LIMIT),
        "ask_first_deadline_secs" => within(ASK_FIRST_DEADLINE_SECS),
        _ => true,
    }
}

/// Set `fields` of `config.json`. Each named field is checked; a file with `project_id` must
/// pass `Config`'s own reader. A file without it is setup in progress (`state/runs.md`).
pub fn write_fields(state: &Path, fields: Map<String, Value>) -> Result<(), SetupError> {
    let named: Vec<String> = fields.keys().cloned().collect();
    let check = |config: &Map<String, Value>| check_config(config, &named);
    update(state, "config.json", fields, check, || Ok(()))
}

/// `write_fields`'s check of `fields` merged into `config`, with no write.
pub(crate) fn check_merged(
    mut config: Map<String, Value>,
    fields: Map<String, Value>,
) -> Result<(), SetupError> {
    let named: Vec<String> = fields.keys().cloned().collect();
    config.extend(fields);
    check_config(&config, &named)
}

fn check_config(config: &Map<String, Value>, named: &[String]) -> Result<(), SetupError> {
    let deadline = Instant::now() + STATE_LOCK_WAIT;
    if let Some(key) = named
        .iter()
        .find(|key| !config_field(key, &config[key.as_str()], deadline))
    {
        return Err(invalid(key));
    }

    // flow-proxy refuses to listen on its own upstream, also when the two are spelled apart.
    let text = |key: &str| config.get(key).and_then(Value::as_str);
    let listen = text("agent_api_url").and_then(listen_origin);
    let upstream = text("paperclip_api_url").and_then(explicit_loopback_origin);
    if listen.is_some_and(|(listen, _)| Some(listen) == upstream) {
        return Err(SetupError::Invalid(
            "agent_api_url must differ from the Paperclip address".into(),
        ));
    }

    match Config::from_value(&Value::Object(config.clone())) {
        Ok(_) => Ok(()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(SetupError::Invalid(error.to_string())),
    }
}

/// Set `fields` of `receiver.json` with the receiver's own rules (`receiver_config`), and run
/// `commit` once they pass, before the file is written: a secret is stored only for valid fields.
pub fn write_receiver(
    state: &Path,
    fields: Map<String, Value>,
    commit: impl FnOnce() -> Result<(), SetupError>,
) -> Result<(), SetupError> {
    update(state, "receiver.json", fields, check_receiver, commit)
}

fn check_receiver(receiver: &Map<String, Value>) -> Result<(), SetupError> {
    let mut copy = receiver.clone();
    let trigger = TriggerSettings::take(&mut copy)
        .map_err(|_| SetupError::Invalid("create the agent and routine first".into()))?;
    let routine = trigger.routine_id.as_deref();
    if path_id(&trigger.routine_trigger_id).is_err()
        || routine.is_some_and(|id| path_id(id).is_err())
        || loopback_origin(&trigger.paperclip_api_url).is_err()
    {
        return Err(invalid("routine settings"));
    }

    if !source(receiver, "slack").is_none_or(slack_valid) {
        return Err(invalid("Slack settings"));
    }
    let host = |linear: &Value| linear["public_host"].as_str().is_none_or(public_host);
    if !source(receiver, "linear").is_none_or(|linear| linear_valid(linear) && host(linear)) {
        return Err(invalid("Linear settings"));
    }
    Ok(())
}

/// The saved Linear public host of `receiver.json`, when it is a host name that the edge check
/// takes.
pub(crate) fn saved_public_host(receiver: &Map<String, Value>) -> Option<&str> {
    source(receiver, "linear")?["public_host"]
        .as_str()
        .filter(|host| public_host(host))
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
