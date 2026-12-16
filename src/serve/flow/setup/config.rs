//! Flow configuration schema, persistence, and input validation.

use super::{FlowEnv, StepError};
use serde::{Deserialize, Serialize};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub(in crate::serve::flow) const DEFAULT_HOST: &str = "127.0.0.1";
pub(in crate::serve::flow) const DEFAULT_PORT: u16 = 39015;
pub(super) const DEFAULT_LABEL_NAME: &str = "ready-for-agent";
pub(super) const KEYCHAIN_SERVICE: &str = "swarm-flow-composio-webhook-secret";
pub(in crate::serve::flow) const MAX_MONITOR_CHANNELS: usize = 10;

pub(super) fn default_chat_role() -> String {
    "chat".into()
}
pub(super) fn default_build_role() -> String {
    "build".into()
}
pub(super) fn default_true() -> bool {
    true
}
pub(super) fn default_api_url() -> String {
    format!("http://{DEFAULT_HOST}:{}", crate::serve::ui::UI_PORT)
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

#[derive(Deserialize)]
struct RuleDefaults {
    max_concurrent_chats: u32,
    debounce_secs: u64,
    debounce_max_secs: u64,
    ignore_head_branches: Vec<String>,
    ignore_title_patterns: Vec<String>,
}

static RULE_DEFAULTS: std::sync::LazyLock<RuleDefaults> = std::sync::LazyLock::new(|| {
    serde_json::from_str(include_str!("../assets/rule_defaults.json"))
        .expect("valid embedded Flow routing defaults")
});

pub(super) fn default_max_concurrent_chats() -> u32 {
    RULE_DEFAULTS.max_concurrent_chats
}
pub(super) fn default_pr_debounce_secs() -> u64 {
    RULE_DEFAULTS.debounce_secs
}
fn default_pr_debounce_max_secs() -> u64 {
    RULE_DEFAULTS.debounce_max_secs
}
fn default_ignore_head_branches() -> Vec<String> {
    RULE_DEFAULTS.ignore_head_branches.clone()
}
fn default_ignore_title_patterns() -> Vec<String> {
    RULE_DEFAULTS.ignore_title_patterns.clone()
}
fn default_base_branch() -> String {
    "main".into()
}
fn default_label_name() -> String {
    DEFAULT_LABEL_NAME.into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::serve::flow) struct RolesConfig {
    #[serde(default = "default_chat_role")]
    pub(in crate::serve::flow) slack_mention: String,
    #[serde(default = "default_build_role")]
    pub(in crate::serve::flow) linear: String,
    #[serde(default = "default_chat_role")]
    pub(in crate::serve::flow) github_pr: String,
    #[serde(default = "default_chat_role")]
    pub(in crate::serve::flow) slack_monitor: String,
}

impl Default for RolesConfig {
    fn default() -> Self {
        Self {
            slack_mention: default_chat_role(),
            linear: default_build_role(),
            github_pr: default_chat_role(),
            slack_monitor: default_chat_role(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::serve::flow) struct SwarmSection {
    #[serde(default = "default_api_url")]
    pub(in crate::serve::flow) api_url: String,
    #[serde(default)]
    pub(in crate::serve::flow) token_path: String,
    #[serde(default)]
    pub(in crate::serve::flow) project_cwd: String,
    #[serde(default = "default_start_timeout_secs")]
    pub(in crate::serve::flow) start_timeout_secs: u64,
    #[serde(default = "default_max_concurrent_chats")]
    pub(in crate::serve::flow) max_concurrent_chats: u32,
    #[serde(default)]
    pub(in crate::serve::flow) roles: RolesConfig,
}

impl Default for SwarmSection {
    fn default() -> Self {
        Self {
            api_url: default_api_url(),
            token_path: String::new(),
            project_cwd: String::new(),
            start_timeout_secs: default_start_timeout_secs(),
            max_concurrent_chats: default_max_concurrent_chats(),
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
            enabled: default_true(),
            team_id: String::new(),
            workspace_url: String::new(),
            user_id: String::new(),
            mention_names: Vec::new(),
            draft_dm_channel_id: String::new(),
            ignore_channels: Vec::new(),
            channel_allowlist: Vec::new(),
            ignore_own_messages: false,
            deliver_to_draft_dm: default_true(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::serve::flow) struct LinearSection {
    #[serde(default)]
    pub(in crate::serve::flow) enabled: bool,
    #[serde(default)]
    pub(in crate::serve::flow) team_id: String,
    #[serde(default)]
    pub(in crate::serve::flow) label_id: String,
    #[serde(default = "default_label_name")]
    pub(in crate::serve::flow) label_name: String,
}

impl Default for LinearSection {
    fn default() -> Self {
        Self {
            enabled: false,
            team_id: String::new(),
            label_id: String::new(),
            label_name: default_label_name(),
        }
    }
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
    #[serde(default = "default_true")]
    pub(in crate::serve::flow) ignore_drafts: bool,
    #[serde(default = "default_true")]
    pub(in crate::serve::flow) ignore_release_prs: bool,
    #[serde(default = "default_ignore_head_branches")]
    pub(in crate::serve::flow) ignore_head_branches: Vec<String>,
    #[serde(default = "default_ignore_title_patterns")]
    pub(in crate::serve::flow) ignore_title_patterns: Vec<String>,
    #[serde(default = "default_pr_debounce_secs")]
    pub(in crate::serve::flow) debounce_secs: u64,
    #[serde(default = "default_pr_debounce_max_secs")]
    pub(in crate::serve::flow) debounce_max_secs: u64,
}

impl Default for GithubSection {
    fn default() -> Self {
        Self {
            enabled: default_true(),
            repo: String::new(),
            base_branch: default_base_branch(),
            username: String::new(),
            trigger_on_review_requested: default_true(),
            trigger_on_assigned: default_true(),
            ignore_drafts: default_true(),
            ignore_release_prs: default_true(),
            ignore_head_branches: default_ignore_head_branches(),
            ignore_title_patterns: default_ignore_title_patterns(),
            debounce_secs: default_pr_debounce_secs(),
            debounce_max_secs: default_pr_debounce_max_secs(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(in crate::serve::flow) struct MonitorSection {
    #[serde(default)]
    pub(in crate::serve::flow) enabled: bool,
    #[serde(default)]
    pub(in crate::serve::flow) channel_ids: Vec<String>,
    #[serde(default)]
    pub(in crate::serve::flow) include_patterns: Vec<String>,
    #[serde(default)]
    pub(in crate::serve::flow) exclude_patterns: Vec<String>,
    #[serde(default = "default_true")]
    pub(in crate::serve::flow) reply_in_thread: bool,
}

impl Default for MonitorSection {
    fn default() -> Self {
        Self {
            enabled: false,
            channel_ids: Vec::new(),
            include_patterns: Vec::new(),
            exclude_patterns: Vec::new(),
            reply_in_thread: default_true(),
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
    #[serde(default = "default_poll_secs")]
    pub(in crate::serve::flow) monitor_poll_interval_secs: u64,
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
    #[serde(default)]
    pub(in crate::serve::flow) monitor: MonitorSection,
}

pub(in crate::serve::flow) fn default_pause_file(dir: &Path) -> PathBuf {
    dir.join("paused")
}

impl FlowConfig {
    pub(in crate::serve::flow) fn workspace(&self) -> (&str, &str) {
        (self.swarm.project_cwd.trim(), self.github.repo.trim())
    }

    pub(super) fn has_workspace(&self) -> bool {
        let (cwd, repo) = self.workspace();
        !cwd.is_empty() && !repo.is_empty()
    }

    pub(in crate::serve::flow) fn default_for(env: &FlowEnv) -> Self {
        Self {
            listen_host: default_host(),
            listen_port: default_port(),
            pause_file: default_pause_file(&env.bridge_dir)
                .to_string_lossy()
                .into_owned(),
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
            monitor_poll_interval_secs: default_poll_secs(),
            watcher_interval_secs: default_watcher_secs(),

            swarm: SwarmSection {
                api_url: env.swarm_api_url.clone(),
                token_path: env.token_path.to_string_lossy().into_owned(),
                ..SwarmSection::default()
            },
            slack: SlackSection::default(),
            linear: LinearSection::default(),
            github: GithubSection::default(),
            monitor: MonitorSection::default(),
        }
    }

    pub(super) fn effective_composio_bin(&self, home: &Path) -> String {
        if self.composio_bin.trim().is_empty() {
            detect_composio_bin(home)
        } else {
            self.composio_bin.clone()
        }
    }

    pub(super) fn effective_gh_bin(&self) -> String {
        if self.gh_bin.trim().is_empty() {
            detect_gh_bin()
        } else {
            self.gh_bin.clone()
        }
    }
}

pub(in crate::serve::flow) fn load_config(dir: &Path) -> Result<Option<FlowConfig>, String> {
    let path = dir.join("config.json");
    let raw = match std::fs::read_to_string(&path) {
        Ok(raw) => raw,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(format!("Could not read {}: {err}", path.display())),
    };

    serde_json::from_str(&raw)
        .map(Some)
        .map_err(|err| format!("Invalid Flow config {}: {err}", path.display()))
}

pub(super) fn save_config(dir: &Path, cfg: &FlowConfig) -> Result<(), StepError> {
    std::fs::create_dir_all(dir)
        .map_err(|e| StepError::Failed(format!("Could not create Flow directory: {e}")))?;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));

    let json = serde_json::to_string_pretty(cfg)
        .map_err(|e| StepError::Failed(format!("Could not serialize config: {e}")))?;

    let path = dir.join("config.json");
    swarm::paths::write_atomic(&path, &format!("{json}\n"))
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
            let text = candidate.to_string_lossy();
            if validate_safe_path(&text, "composio path").is_ok() {
                return text.into_owned();
            }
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

fn is_safe_ident(s: &str, max_len: usize) -> bool {
    !s.is_empty()
        && s.len() <= max_len
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

pub(super) fn validate_project_name(name: &str) -> Result<String, StepError> {
    let trimmed = name.trim();
    if !is_safe_ident(trimmed, 128) {
        return Err(StepError::BadRequest(
            "Composio project name must be 1–128 letters, digits, '.', '_' or '-'. Run `composio dev init` first to see your project name.".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn validate_repo(repo: &str) -> Result<String, StepError> {
    let trimmed = repo.trim();
    if swarm::view::github::name(trimmed).is_none() {
        return Err(StepError::BadRequest(
            "GitHub repo must look like owner/repo.".into(),
        ));
    }
    Ok(trimmed.to_owned())
}

pub(super) fn validate_role(role: &str) -> Result<String, StepError> {
    let trimmed = role.trim();
    if !is_safe_ident(trimmed, 64) {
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

pub(super) fn is_draft_dm_channel(id: &str) -> bool {
    id.trim().starts_with('D')
}

pub(super) fn validate_monitor_channel_id(id: &str) -> Result<String, StepError> {
    let trimmed = id.trim();
    let valid = (2..=32).contains(&trimmed.len())
        && trimmed.as_bytes().first() == Some(&b'C')
        && trimmed
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    if !valid {
        return Err(StepError::BadRequest(format!(
            "Invalid Slack monitoring channel ID `{trimmed}` (expected a public/private channel ID starting with C, not a DM)."
        )));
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
