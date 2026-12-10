//! Flow configuration schema, persistence, and input validation.

use super::{FlowEnv, StepError};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub(in crate::serve::flow) const DEFAULT_HOST: &str = "127.0.0.1";
pub(in crate::serve::flow) const DEFAULT_PORT: u16 = 39015;
pub(super) const KEYCHAIN_SERVICE: &str = "swarm-flow-composio-webhook-secret";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::serve::flow) struct RolesConfig {
    #[serde(default = "default_chat_role")]
    pub(in crate::serve::flow) slack_mention: String,
    #[serde(default = "default_build_role")]
    pub(in crate::serve::flow) linear: String,
    #[serde(default = "default_chat_role")]
    pub(in crate::serve::flow) github_pr: String,
}

impl Default for RolesConfig {
    fn default() -> Self {
        Self {
            slack_mention: default_chat_role(),
            linear: default_build_role(),
            github_pr: default_chat_role(),
        }
    }
}

pub(super) fn default_chat_role() -> String {
    "chat".into()
}
pub(super) fn default_build_role() -> String {
    "build".into()
}
pub(super) fn default_true() -> bool {
    true
}
fn default_host() -> String {
    DEFAULT_HOST.into()
}
fn default_port() -> u16 {
    DEFAULT_PORT
}
fn default_keychain_service() -> String {
    KEYCHAIN_SERVICE.into()
}
fn default_poll_secs() -> u64 {
    60
}
fn default_watcher_secs() -> u64 {
    20
}
fn default_start_timeout_secs() -> u64 {
    90
}
fn default_base_branch() -> String {
    "main".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::serve::flow) struct SwarmSection {
    #[serde(default)]
    pub(in crate::serve::flow) api_url: String,
    #[serde(default)]
    pub(in crate::serve::flow) token_path: String,
    #[serde(default)]
    pub(in crate::serve::flow) project_cwd: String,
    #[serde(default = "default_start_timeout_secs")]
    pub(in crate::serve::flow) start_timeout_secs: u64,
    #[serde(default)]
    pub(in crate::serve::flow) roles: RolesConfig,
}

impl Default for SwarmSection {
    fn default() -> Self {
        Self {
            api_url: "http://127.0.0.1:4747".into(),
            token_path: String::new(),
            project_cwd: String::new(),
            start_timeout_secs: default_start_timeout_secs(),
            roles: RolesConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::serve::flow) struct SlackSection {
    #[serde(default = "default_true")]
    pub(in crate::serve::flow) enabled: bool,
    #[serde(default)]
    pub(in crate::serve::flow) team_id: String,
    #[serde(default)]
    pub(in crate::serve::flow) workspace_url: String,
    #[serde(default)]
    pub(in crate::serve::flow) user_id: String,
    #[serde(default)]
    pub(in crate::serve::flow) mention_names: Vec<String>,
    #[serde(default)]
    pub(in crate::serve::flow) draft_dm_channel_id: String,
    #[serde(default)]
    pub(in crate::serve::flow) ignore_channels: Vec<String>,
    #[serde(default)]
    pub(in crate::serve::flow) channel_allowlist: Vec<String>,
    #[serde(default)]
    pub(in crate::serve::flow) ignore_own_messages: bool,
    #[serde(default = "default_true")]
    pub(in crate::serve::flow) deliver_to_draft_dm: bool,
}

impl Default for SlackSection {
    fn default() -> Self {
        Self {
            enabled: true,
            team_id: String::new(),
            workspace_url: String::new(),
            user_id: String::new(),
            mention_names: Vec::new(),
            draft_dm_channel_id: String::new(),
            ignore_channels: Vec::new(),
            channel_allowlist: Vec::new(),
            ignore_own_messages: false,
            deliver_to_draft_dm: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub(in crate::serve::flow) struct LinearSection {
    #[serde(default)]
    pub(in crate::serve::flow) enabled: bool,
    #[serde(default)]
    pub(in crate::serve::flow) team_id: String,
    #[serde(default)]
    pub(in crate::serve::flow) label_id: String,
    #[serde(default)]
    pub(in crate::serve::flow) label_name: String,
    #[serde(default)]
    pub(in crate::serve::flow) reply_comment: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::serve::flow) struct GithubSection {
    #[serde(default = "default_true")]
    pub(in crate::serve::flow) enabled: bool,
    #[serde(default)]
    pub(in crate::serve::flow) repo: String,
    #[serde(default = "default_base_branch")]
    pub(in crate::serve::flow) base_branch: String,
    #[serde(default)]
    pub(in crate::serve::flow) username: String,
    #[serde(default = "default_true")]
    pub(in crate::serve::flow) trigger_on_review_requested: bool,
    #[serde(default = "default_true")]
    pub(in crate::serve::flow) trigger_on_assigned: bool,
}

impl Default for GithubSection {
    fn default() -> Self {
        Self {
            enabled: true,
            repo: String::new(),
            base_branch: default_base_branch(),
            username: String::new(),
            trigger_on_review_requested: true,
            trigger_on_assigned: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::serve::flow) struct FlowConfig {
    #[serde(default = "default_host")]
    pub(in crate::serve::flow) listen_host: String,
    #[serde(default = "default_port")]
    pub(in crate::serve::flow) listen_port: u16,
    #[serde(default)]
    pub(in crate::serve::flow) pause_file: String,
    #[serde(default)]
    pub(in crate::serve::flow) prompts_dir: String,
    #[serde(default)]
    pub(in crate::serve::flow) composio_bin: String,
    #[serde(default)]
    pub(in crate::serve::flow) composio_project: String,
    #[serde(default)]
    pub(in crate::serve::flow) gh_bin: String,
    #[serde(default = "default_keychain_service")]
    pub(in crate::serve::flow) webhook_secret_keychain_service: String,
    #[serde(default = "default_poll_secs")]
    pub(in crate::serve::flow) linear_poll_interval_secs: u64,
    #[serde(default = "default_poll_secs")]
    pub(in crate::serve::flow) github_poll_interval_secs: u64,
    #[serde(default = "default_watcher_secs")]
    pub(in crate::serve::flow) watcher_interval_secs: u64,
    #[serde(default)]
    pub(in crate::serve::flow) swarm: SwarmSection,
    #[serde(default)]
    pub(in crate::serve::flow) slack: SlackSection,
    #[serde(default)]
    pub(in crate::serve::flow) linear: LinearSection,
    #[serde(default)]
    pub(in crate::serve::flow) github: GithubSection,
}

impl FlowConfig {
    pub(super) fn default_for(env: &FlowEnv) -> Self {
        Self {
            listen_host: default_host(),
            listen_port: default_port(),
            pause_file: env.bridge_dir.join("paused").to_string_lossy().into_owned(),
            prompts_dir: env
                .bridge_dir
                .join("prompts")
                .to_string_lossy()
                .into_owned(),
            composio_bin: detect_composio_bin(&env.home),
            composio_project: String::new(),
            gh_bin: detect_gh_bin(),
            webhook_secret_keychain_service: default_keychain_service(),
            linear_poll_interval_secs: default_poll_secs(),
            github_poll_interval_secs: default_poll_secs(),
            watcher_interval_secs: default_watcher_secs(),
            swarm: SwarmSection {
                api_url: env.swarm_api_url.clone(),
                token_path: env.token_path.to_string_lossy().into_owned(),
                project_cwd: String::new(),
                start_timeout_secs: default_start_timeout_secs(),
                roles: RolesConfig::default(),
            },
            slack: SlackSection::default(),
            linear: LinearSection {
                label_name: "ready-for-agent".into(),
                ..LinearSection::default()
            },
            github: GithubSection::default(),
        }
    }
}

pub(in crate::serve::flow) fn load_config(dir: &Path) -> Option<FlowConfig> {
    let raw = std::fs::read_to_string(dir.join("config.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

pub(super) fn save_config(dir: &Path, cfg: &FlowConfig) -> Result<(), StepError> {
    std::fs::create_dir_all(dir)
        .map_err(|e| StepError::Failed(format!("Could not create Flow directory: {e}")))?;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| StepError::Failed(format!("Could not serialize config: {e}")))?;
    let path = dir.join("config.json");
    let tmp = dir.join(format!(".config.{}.tmp", uuid::Uuid::new_v4()));
    std::fs::write(&tmp, format!("{json}\n"))
        .map_err(|e| StepError::Failed(format!("Could not write config: {e}")))?;
    let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    std::fs::rename(&tmp, &path)
        .map_err(|e| StepError::Failed(format!("Could not save config: {e}")))?;
    Ok(())
}

/// Read composio_project from config, falling back to an existing run-listener.sh `--project-name`.
pub(in crate::serve::flow) fn effective_composio_project(dir: &Path, cfg: &FlowConfig) -> String {
    if !cfg.composio_project.trim().is_empty() {
        return cfg.composio_project.trim().to_owned();
    }
    let Ok(script) = std::fs::read_to_string(dir.join("run-listener.sh")) else {
        return String::new();
    };
    let mut parts = script.split_whitespace();
    while let Some(part) = parts.next() {
        if part == "--project-name"
            && let Some(val) = parts.next()
        {
            return val.trim_matches('\'').trim_matches('"').to_owned();
        }
    }
    String::new()
}

pub(super) fn detect_composio_bin(home: &Path) -> String {
    for candidate in [
        home.join(".local/bin/composio"),
        PathBuf::from("/opt/homebrew/bin/composio"),
        PathBuf::from("/usr/local/bin/composio"),
    ] {
        if candidate.is_file() {
            return candidate.to_string_lossy().into_owned();
        }
    }
    "composio".into()
}

pub(super) fn detect_gh_bin() -> String {
    for candidate in ["/opt/homebrew/bin/gh", "/usr/local/bin/gh"] {
        if Path::new(candidate).is_file() {
            return candidate.to_owned();
        }
    }
    "gh".into()
}

pub(super) fn validate_project_name(name: &str) -> Result<String, StepError> {
    let trimmed = name.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return Err(StepError::BadRequest(
            "Composio project name must be 1–128 letters, digits, '.', '_' or '-'. Run `composio dev init` first to see your project name.".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn validate_repo(repo: &str) -> Result<String, StepError> {
    let trimmed = repo.trim();
    let Some((owner, name)) = trimmed.split_once('/') else {
        return Err(StepError::BadRequest(
            "GitHub repo must look like owner/repo.".into(),
        ));
    };
    let valid_part = |s: &str| {
        !s.is_empty()
            && !s.contains("..")
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    };
    if !valid_part(owner) || !valid_part(name) {
        return Err(StepError::BadRequest(
            "GitHub repo must look like owner/repo.".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn validate_role(role: &str) -> Result<String, StepError> {
    let trimmed = role.trim();
    if trimmed.is_empty()
        || trimmed.len() > 64
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
    {
        return Err(StepError::BadRequest(format!(
            "Invalid Swarm role name: {role}"
        )));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn validate_branch(branch: &str) -> Result<String, StepError> {
    let trimmed = branch.trim();
    if trimmed.is_empty()
        || trimmed.len() > 128
        || trimmed.contains("..")
        || trimmed
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
    {
        return Err(StepError::BadRequest("Invalid base branch name.".into()));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn validate_safe_path(path: &str, label: &str) -> Result<String, StepError> {
    let trimmed = path.trim();
    if trimmed.is_empty()
        || trimmed.contains('\0')
        || trimmed.contains('\n')
        || trimmed.contains('\'')
    {
        return Err(StepError::BadRequest(format!("Invalid {label}.")));
    }
    Ok(trimmed.to_owned())
}
