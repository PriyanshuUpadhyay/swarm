//! Guided setup orchestration (`GET/POST /api/flow/setup`) for Swarm-native Flow.

mod config;
mod install;
mod probe;
mod rows;

use super::super::*;
use std::os::unix::fs::PermissionsExt;

pub(super) use config::{DEFAULT_HOST, DEFAULT_PORT, effective_composio_project, load_config};
pub(super) use install::LISTENER_LABEL;
pub(super) use probe::{probe_bridge_health, probe_enabled, probe_launchd_running};
pub(super) use rows::read_setup;

use config::{
    FlowConfig, default_build_role, default_chat_role, default_true, detect_composio_bin,
    detect_gh_bin, save_config, validate_branch, validate_project_name, validate_repo,
    validate_role, validate_safe_path,
};
use install::{
    BRIDGE_LABEL, ensure_keychain_secret, install_launch_agent, render_listener_script,
    uninstall_launch_agent, write_bridge_files, write_prompts,
};
use probe::{autodetect_slack, probe_gh_user};

pub(super) struct FlowEnv {
    pub(super) bridge_dir: PathBuf,
    pub(super) home: PathBuf,
    pub(super) swarm_api_url: String,
    pub(super) token_path: PathBuf,
    pub(super) probe_system: bool,
}

impl FlowEnv {
    pub(super) fn for_app(app: &App) -> Self {
        let port = if app.port == 0 { 4747 } else { app.port };
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| app.root.clone());
        Self {
            bridge_dir: super::bridge_dir(app),
            home,
            swarm_api_url: format!("http://127.0.0.1:{port}"),
            token_path: app.root.join("ui-token"),
            probe_system: probe_enabled(),
        }
    }
}

#[derive(Debug)]
pub(super) enum StepError {
    BadRequest(String),
    Failed(String),
}

#[derive(Deserialize)]
#[serde(tag = "step", rename_all = "snake_case", deny_unknown_fields)]
pub(in crate::serve) enum SetupRequest {
    ComposioProject {
        project_name: String,
        #[serde(default)]
        composio_bin: String,
    },
    Workspace {
        project_cwd: String,
        repo: String,
        base_branch: String,
        #[serde(default = "default_chat_role")]
        slack_role: String,
        #[serde(default = "default_build_role")]
        linear_role: String,
        #[serde(default = "default_chat_role")]
        github_role: String,
    },
    Slack {
        enabled: bool,
        #[serde(default)]
        team_id: String,
        #[serde(default)]
        workspace_url: String,
        #[serde(default)]
        user_id: String,
        #[serde(default)]
        mention_names: Vec<String>,
        #[serde(default)]
        draft_dm_channel_id: String,
        #[serde(default)]
        ignore_own_messages: bool,
    },
    SlackAutodetect,
    Github {
        enabled: bool,
        #[serde(default)]
        username: String,
        #[serde(default = "default_true")]
        trigger_on_review_requested: bool,
        #[serde(default = "default_true")]
        trigger_on_assigned: bool,
    },
    Linear {
        enabled: bool,
        #[serde(default)]
        team_id: String,
        #[serde(default)]
        label_id: String,
        #[serde(default)]
        label_name: String,
    },
    Prompts {
        #[serde(default)]
        overwrite: bool,
    },
    BridgeInstall,
    BridgeUninstall,
}

pub(super) fn apply_step(env: &FlowEnv, req: SetupRequest) -> Result<Value, StepError> {
    let mut cfg = load_config(&env.bridge_dir).unwrap_or_else(|| FlowConfig::default_for(env));
    cfg.pause_file = env.bridge_dir.join("paused").to_string_lossy().into_owned();
    cfg.prompts_dir = env
        .bridge_dir
        .join("prompts")
        .to_string_lossy()
        .into_owned();
    cfg.swarm.api_url = env.swarm_api_url.clone();
    cfg.swarm.token_path = env.token_path.to_string_lossy().into_owned();
    if cfg.gh_bin.trim().is_empty() {
        cfg.gh_bin = detect_gh_bin();
    }
    if cfg.composio_bin.trim().is_empty() {
        cfg.composio_bin = detect_composio_bin(&env.home);
    }

    match req {
        SetupRequest::ComposioProject {
            project_name,
            composio_bin,
        } => {
            cfg.composio_project = validate_project_name(&project_name)?;
            if !composio_bin.trim().is_empty() {
                cfg.composio_bin = validate_safe_path(&composio_bin, "composio path")?;
            }
            save_config(&env.bridge_dir, &cfg)?;
            Ok(json!({
                "notice": format!("Saved Composio developer project {}.", cfg.composio_project)
            }))
        }
        SetupRequest::Workspace {
            project_cwd,
            repo,
            base_branch,
            slack_role,
            linear_role,
            github_role,
        } => {
            let cwd = validate_safe_path(&project_cwd, "workspace folder")?;
            if !Path::new(&cwd).is_absolute() || !Path::new(&cwd).is_dir() {
                return Err(StepError::BadRequest(
                    "Workspace folder must be an existing absolute directory.".into(),
                ));
            }
            cfg.swarm.project_cwd = cwd;
            cfg.github.repo = validate_repo(&repo)?;
            cfg.github.base_branch = validate_branch(&base_branch)?;
            cfg.swarm.roles.slack_mention = validate_role(&slack_role)?;
            cfg.swarm.roles.linear = validate_role(&linear_role)?;
            cfg.swarm.roles.github_pr = validate_role(&github_role)?;
            save_config(&env.bridge_dir, &cfg)?;
            Ok(json!({ "notice": "Saved target workspace and Swarm roles." }))
        }
        SetupRequest::Slack {
            enabled,
            team_id,
            workspace_url,
            user_id,
            mention_names,
            draft_dm_channel_id,
            ignore_own_messages,
        } => {
            cfg.slack.enabled = enabled;
            if enabled {
                if team_id.trim().is_empty()
                    || user_id.trim().is_empty()
                    || draft_dm_channel_id.trim().is_empty()
                {
                    return Err(StepError::BadRequest(
                        "When Slack is enabled, Team ID, User ID, and self-DM channel ID are required.".into(),
                    ));
                }
                cfg.slack.team_id = team_id.trim().to_owned();
                cfg.slack.workspace_url = workspace_url.trim().trim_end_matches('/').to_owned();
                cfg.slack.user_id = user_id.trim().to_owned();
                cfg.slack.mention_names = mention_names
                    .into_iter()
                    .map(|s| s.trim().to_owned())
                    .filter(|s| !s.is_empty())
                    .collect();
                let dm = draft_dm_channel_id.trim().to_owned();
                cfg.slack.draft_dm_channel_id = dm.clone();
                if !cfg.slack.ignore_channels.contains(&dm) {
                    cfg.slack.ignore_channels = vec![dm];
                }
                cfg.slack.ignore_own_messages = ignore_own_messages;
            }
            save_config(&env.bridge_dir, &cfg)?;
            Ok(json!({
                "notice": if enabled { "Saved Slack mention and self-DM settings." } else { "Disabled Slack intake." }
            }))
        }
        SetupRequest::SlackAutodetect => {
            if !env.probe_system {
                return Err(StepError::Failed(
                    "Auto-detect is unavailable in test mode.".into(),
                ));
            }
            autodetect_slack(&cfg.composio_bin)
        }
        SetupRequest::Github {
            enabled,
            username,
            trigger_on_review_requested,
            trigger_on_assigned,
        } => {
            cfg.github.enabled = enabled;
            let trimmed = username.trim();
            if !trimmed.is_empty() {
                cfg.github.username = trimmed.to_owned();
            } else if enabled
                && env.probe_system
                && let Some(login) = probe_gh_user(&cfg.gh_bin)
            {
                cfg.github.username = login;
            }
            cfg.github.trigger_on_review_requested = trigger_on_review_requested;
            cfg.github.trigger_on_assigned = trigger_on_assigned;
            save_config(&env.bridge_dir, &cfg)?;
            Ok(json!({
                "notice": if enabled { "Saved GitHub PR review settings." } else { "Disabled GitHub PR intake." }
            }))
        }
        SetupRequest::Linear {
            enabled,
            team_id,
            label_id,
            label_name,
        } => {
            cfg.linear.enabled = enabled;
            if enabled {
                if team_id.trim().is_empty() || label_id.trim().is_empty() {
                    return Err(StepError::BadRequest(
                        "When Linear is enabled, Team ID and Trigger Label ID are required.".into(),
                    ));
                }
                cfg.linear.team_id = team_id.trim().to_owned();
                cfg.linear.label_id = label_id.trim().to_owned();
                cfg.linear.label_name = if label_name.trim().is_empty() {
                    "ready-for-agent".into()
                } else {
                    label_name.trim().to_owned()
                };
            }
            save_config(&env.bridge_dir, &cfg)?;
            Ok(json!({
                "notice": if enabled { "Saved Linear polling settings." } else { "Disabled Linear intake." }
            }))
        }
        SetupRequest::Prompts { overwrite } => {
            let prompts_dir = env.bridge_dir.join("prompts");
            let count = write_prompts(&prompts_dir, overwrite)?;
            save_config(&env.bridge_dir, &cfg)?;
            let notice = if count == 0 {
                "All 3 prompt files already exist; kept your edits.".into()
            } else {
                format!(
                    "Wrote {count} prompt template(s) into {}.",
                    prompts_dir.display()
                )
            };
            Ok(json!({ "notice": notice }))
        }
        SetupRequest::BridgeInstall => {
            if cfg.swarm.project_cwd.trim().is_empty() || cfg.github.repo.trim().is_empty() {
                return Err(StepError::BadRequest(
                    "Save the Workspace & roles step before installing the bridge.".into(),
                ));
            }
            let project = effective_composio_project(&env.bridge_dir, &cfg);
            if cfg.slack.enabled && project.is_empty() {
                return Err(StepError::BadRequest(
                    "Save your Composio developer project before installing the bridge.".into(),
                ));
            }
            if !project.is_empty() {
                cfg.composio_project = validate_project_name(&project)?;
            }

            write_bridge_files(&env.bridge_dir)?;
            let _ = write_prompts(&env.bridge_dir.join("prompts"), false)?;
            save_config(&env.bridge_dir, &cfg)?;

            let listener_sh = env.bridge_dir.join("run-listener.sh");
            if !cfg.composio_project.is_empty() {
                let script = render_listener_script(&cfg, &cfg.composio_project);
                std::fs::write(&listener_sh, script).map_err(|e| {
                    StepError::Failed(format!("Could not write run-listener.sh: {e}"))
                })?;
                let _ =
                    std::fs::set_permissions(&listener_sh, std::fs::Permissions::from_mode(0o700));
            }

            if !env.probe_system {
                return Ok(json!({
                    "notice": "Wrote bridge files, config.json, and prompt templates (LaunchAgents skipped in test mode)."
                }));
            }

            ensure_keychain_secret(&cfg.webhook_secret_keychain_service)?;
            let agents_dir = env.home.join("Library/LaunchAgents");
            let logs_dir = env.home.join("Library/Logs/swarm-flow");
            install_launch_agent(
                &agents_dir,
                &logs_dir,
                BRIDGE_LABEL,
                &[
                    "/usr/bin/python3".into(),
                    env.bridge_dir
                        .join("bridge.py")
                        .to_string_lossy()
                        .into_owned(),
                    env.bridge_dir
                        .join("config.json")
                        .to_string_lossy()
                        .into_owned(),
                ],
                "flow-composio-bridge",
            )?;
            if cfg.slack.enabled && !cfg.composio_project.is_empty() {
                install_launch_agent(
                    &agents_dir,
                    &logs_dir,
                    LISTENER_LABEL,
                    &["/bin/sh".into(), listener_sh.to_string_lossy().into_owned()],
                    "flow-composio-listener",
                )?;
            } else {
                uninstall_launch_agent(&agents_dir, LISTENER_LABEL);
            }
            Ok(json!({
                "notice": "Installed and started flow-composio-bridge and flow-composio-listener."
            }))
        }
        SetupRequest::BridgeUninstall => {
            if env.probe_system {
                let agents_dir = env.home.join("Library/LaunchAgents");
                uninstall_launch_agent(&agents_dir, BRIDGE_LABEL);
                uninstall_launch_agent(&agents_dir, LISTENER_LABEL);
            }
            Ok(json!({ "notice": "Stopped and removed Flow background LaunchAgents." }))
        }
    }
}
