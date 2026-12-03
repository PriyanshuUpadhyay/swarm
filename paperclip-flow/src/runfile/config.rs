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
}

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

fn invalid_config(field: Option<&'static str>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, InvalidConfig(field))
}

impl Config {
    pub fn read(state: &Path) -> io::Result<Self> {
        let value = read_json(&state.join("config.json"))?;
        let field = |name| {
            value[name]
                .as_str()
                .filter(|text| !text.trim().is_empty())
                .map(str::to_owned)
                .ok_or_else(|| invalid_config(Some(name)))
        };

        let optional = |name| match value.get(name) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(_) => Err(invalid_config(None)),
        };

        let tree_task_limit = || {
            value["tree_task_limit"]
                .as_u64()
                .filter(|limit| (MIN_TREE_TASK_LIMIT..=MAX_TREE_TASK_LIMIT).contains(limit))
                .ok_or_else(|| invalid_config(Some("tree_task_limit")))
        };

        Ok(Self {
            project_id: field("project_id")?,
            repo: field("repo")?,
            base_branch: field("base_branch")?,
            paperclip_web_url: field("paperclip_web_url")?,
            paperclip_api_url: optional("paperclip_api_url")?,
            company_id: optional("company_id")?,
            tree_task_limit: tree_task_limit()?,
        })
    }
}
