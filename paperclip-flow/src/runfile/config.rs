use super::{MAX_TREE_TASK_LIMIT, MIN_TREE_TASK_LIMIT};
use crate::read_json;
use serde_json::Value;
use std::{io, path::Path};

#[derive(Debug)]
pub struct Config {
    pub project_id: String,
    pub repo: String,
    pub base_branch: String,
    pub paperclip_web_url: String,
    pub tree_task_limit: u64,
    pub paperclip_api_url: Option<String>,
    pub company_id: Option<String>,
    /// The flow-proxy origin, the only Paperclip address an agent may reach. Only flow-wrap and
    /// flow-proxy need it and check it, so Stop, the page and other readers work without it.
    pub agent_api_url: Option<String>,
    /// The one loopback port that the publish step may reach, for a push to a local git server.
    pub publish_loopback_port: Option<u16>,
    /// The raw `ask_first_deadline_secs`; [`Config::ask_first_deadline_secs`] reads it.
    ask_first_deadline: Option<Value>,
}

pub const ASK_FIRST_DEADLINE_SECS: std::ops::RangeInclusive<u64> = 60..=86_400;
pub const DEFAULT_ASK_FIRST_DEADLINE_SECS: u64 = 1800;

#[derive(Debug)]
pub struct InvalidConfig(Option<&'static str>);

impl std::fmt::Display for InvalidConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("invalid flow configuration")?;
        if let Some(field) = self.0 {
            write!(f, ": {field}")?;
        }
        Ok(())
    }
}

impl std::error::Error for InvalidConfig {}

pub(crate) fn invalid_config(field: Option<&'static str>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, InvalidConfig(field))
}

impl Config {
    pub fn read(state: &Path) -> io::Result<Self> {
        Self::from_value(&read_json(&state.join("config.json"))?)
    }

    /// The Paperclip address and company, for a reader that needs only these two, such as Stop's
    /// company pause: a file with them but no `project_id` (setup in progress) still names a
    /// company. A missing file or field is `None`; a field that is not a string is invalid.
    pub fn read_company(state: &Path) -> io::Result<Option<(String, String)>> {
        let value = match read_json(&state.join("config.json")) {
            Ok(value) if value.is_object() => value,
            Ok(_) => return Err(invalid_config(None)),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };

        let url = optional(&value, "paperclip_api_url")?;
        let company = optional(&value, "company_id")?;
        Ok(url.zip(company))
    }

    /// How long an ask-first request may wait for the owner before flow-watchdog declines it.
    /// Only the ask-first sweep and its page line need it, so a bad value fails only there.
    pub fn ask_first_deadline_secs(&self) -> io::Result<u64> {
        match &self.ask_first_deadline {
            None => Ok(DEFAULT_ASK_FIRST_DEADLINE_SECS),
            Some(secs) => secs
                .as_u64()
                .filter(|secs| ASK_FIRST_DEADLINE_SECS.contains(secs))
                .ok_or_else(|| invalid_config(Some("ask_first_deadline_secs"))),
        }
    }

    /// The reader's rules for a file's JSON value, also for a value that the setup panel is
    /// about to write.
    pub fn from_value(value: &Value) -> io::Result<Self> {
        // The setup panel writes the file one row at a time. Until its company step adds
        // `project_id`, every reader treats the file as missing: Flow is not set up yet.
        if value
            .as_object()
            .is_some_and(|fields| !fields.contains_key("project_id"))
        {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                InvalidConfig(Some("project_id")),
            ));
        }

        let field = |name| {
            value[name]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| invalid_config(Some(name)))
        };

        let tree_task_limit = || {
            value["tree_task_limit"]
                .as_u64()
                .filter(|limit| (MIN_TREE_TASK_LIMIT..=MAX_TREE_TASK_LIMIT).contains(limit))
                .ok_or_else(|| invalid_config(Some("tree_task_limit")))
        };

        // A value that is not a string reads as absent, not as an invalid file: Stop's Paperclip
        // pause and the page read this file too and must not fail on it. flow-wrap refuses the
        // start in both cases.
        let agent_api_url = value["agent_api_url"].as_str().map(str::to_owned);
        let publish_loopback_port = value["publish_loopback_port"]
            .as_u64()
            .and_then(|port| u16::try_from(port).ok());

        Ok(Self {
            project_id: field("project_id")?,
            repo: field("repo")?,
            base_branch: field("base_branch")?,
            paperclip_web_url: field("paperclip_web_url")?,
            paperclip_api_url: optional(value, "paperclip_api_url")?,
            company_id: optional(value, "company_id")?,
            tree_task_limit: tree_task_limit()?,
            ask_first_deadline: value.get("ask_first_deadline_secs").cloned(),
            agent_api_url,
            publish_loopback_port,
        })
    }
}

fn optional(value: &Value, name: &str) -> io::Result<Option<String>> {
    match value.get(name) {
        None => Ok(None),
        Some(Value::String(text)) => Ok(Some(text.clone())),
        Some(_) => Err(invalid_config(None)),
    }
}
