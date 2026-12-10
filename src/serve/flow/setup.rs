//! Guided setup orchestration (`GET/POST /api/flow/setup`) for Swarm-native Flow.

mod config;
mod install;
mod probe;
mod rows;

use super::super::*;
use std::os::unix::fs::PermissionsExt;
use std::sync::Mutex;

pub(super) use config::{
    DEFAULT_HOST, DEFAULT_PORT, FlowConfig, effective_composio_project, load_config,
};
pub(super) use install::LISTENER_LABEL;
pub(super) use probe::{probe_bridge_health, probe_enabled, probe_launchd_running};
pub(super) use rows::read_setup;

use config::{
    DEFAULT_LABEL_NAME, default_api_url, default_build_role, default_chat_role, default_true,
    detect_composio_bin, detect_gh_bin, save_config, validate_branch, validate_project_name,
    validate_repo, validate_role, validate_safe_path,
};
use install::{
    BRIDGE_LABEL, PROMPT_FILES, ensure_keychain_secret, install_launch_agent,
    render_listener_script, uninstall_launch_agent, uninstall_legacy_agents, write_bridge_files,
    write_prompts,
};
use probe::{autodetect_slack, probe_gh_user};

static SETUP_LOCK: Mutex<()> = Mutex::new(());

pub(super) struct FlowEnv {
    pub(super) bridge_dir: PathBuf,
    pub(super) home: PathBuf,
    pub(super) swarm_api_url: String,
    pub(super) token_path: PathBuf,
    pub(super) probe_system: bool,
}

impl FlowEnv {
    pub(super) fn for_app(app: &App) -> Self {
        let swarm_api_url = if app.ui && app.port != 0 {
            format!("http://{DEFAULT_HOST}:{}", app.port)
        } else {
            default_api_url()
        };

        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| app.root.clone());

        Self {
            bridge_dir: super::bridge_dir(app),
            home,
            swarm_api_url,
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

fn sync_listener_if_installed(env: &FlowEnv, cfg: &FlowConfig) -> Result<(), StepError> {
    let listener_sh = env.bridge_dir.join("run-listener.sh");
    let project = effective_composio_project(&env.bridge_dir, cfg);

    if !project.is_empty() && listener_sh.is_file() {
        let script = render_listener_script(cfg, &project);
        std::fs::write(&listener_sh, script)
            .map_err(|e| StepError::Failed(format!("Could not write run-listener.sh: {e}")))?;
        let _ = std::fs::set_permissions(&listener_sh, std::fs::Permissions::from_mode(0o700));
    }

    if !env.probe_system {
        return Ok(());
    }

    let agents_dir = env.home.join("Library/LaunchAgents");
    let logs_dir = env.home.join("Library/Logs/swarm-flow");
    let listener_plist = agents_dir.join(format!("{LISTENER_LABEL}.plist"));

    if cfg.slack.enabled && !project.is_empty() && listener_plist.is_file() {
        install_launch_agent(
            &agents_dir,
            &logs_dir,
            LISTENER_LABEL,
            &["/bin/sh".into(), listener_sh.to_string_lossy().into_owned()],
            "flow-composio-listener",
        )?;
    } else if !cfg.slack.enabled && listener_plist.is_file() {
        let _ = uninstall_launch_agent(&agents_dir, LISTENER_LABEL);
    }
    Ok(())
}

fn apply_composio_project(
    env: &FlowEnv,
    cfg: &mut FlowConfig,
    project_name: String,
    composio_bin: String,
) -> Result<Value, StepError> {
    cfg.composio_project = validate_project_name(&project_name)?;
    if !composio_bin.trim().is_empty() {
        cfg.composio_bin = validate_safe_path(&composio_bin, "composio path")?;
    }

    save_config(&env.bridge_dir, cfg)?;
    sync_listener_if_installed(env, cfg)?;

    Ok(json!({
        "notice": format!("Saved Composio developer project {}.", cfg.composio_project)
    }))
}

fn apply_workspace(
    env: &FlowEnv,
    cfg: &mut FlowConfig,
    project_cwd: String,
    repo: String,
    base_branch: String,
    roles: (String, String, String),
) -> Result<Value, StepError> {
    let cwd = validate_safe_path(&project_cwd, "workspace folder")?;
    if !Path::new(&cwd).is_absolute() || !Path::new(&cwd).is_dir() {
        return Err(StepError::BadRequest(
            "Workspace folder must be an existing absolute directory.".into(),
        ));
    }

    cfg.swarm.project_cwd = cwd;
    cfg.github.repo = validate_repo(&repo)?;
    cfg.github.base_branch = validate_branch(&base_branch)?;
    cfg.swarm.roles.slack_mention = validate_role(&roles.0)?;
    cfg.swarm.roles.linear = validate_role(&roles.1)?;
    cfg.swarm.roles.github_pr = validate_role(&roles.2)?;

    save_config(&env.bridge_dir, cfg)?;
    Ok(json!({ "notice": "Saved target workspace and Swarm roles." }))
}

struct SlackInput {
    enabled: bool,
    team_id: String,
    workspace_url: String,
    user_id: String,
    mention_names: Vec<String>,
    draft_dm_channel_id: String,
    ignore_own_messages: bool,
}

fn apply_slack(env: &FlowEnv, cfg: &mut FlowConfig, input: SlackInput) -> Result<Value, StepError> {
    let SlackInput {
        enabled,
        team_id,
        workspace_url,
        user_id,
        mention_names,
        draft_dm_channel_id,
        ignore_own_messages,
    } = input;
    cfg.slack.enabled = enabled;
    if enabled {
        if team_id.trim().is_empty()
            || user_id.trim().is_empty()
            || draft_dm_channel_id.trim().is_empty()
        {
            return Err(StepError::BadRequest(
                "When Slack is enabled, Team ID, User ID, and self-DM channel ID are required."
                    .into(),
            ));
        }

        let prev_dm = cfg.slack.draft_dm_channel_id.clone();
        let dm = draft_dm_channel_id.trim().to_owned();
        cfg.slack.team_id = team_id.trim().to_owned();
        cfg.slack.workspace_url = workspace_url.trim().trim_end_matches('/').to_owned();
        cfg.slack.user_id = user_id.trim().to_owned();
        cfg.slack.mention_names = mention_names
            .into_iter()
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();

        cfg.slack.draft_dm_channel_id = dm.clone();
        if !prev_dm.is_empty() && prev_dm != dm {
            cfg.slack.ignore_channels.retain(|ch| ch != &prev_dm);
        }
        if !cfg.slack.ignore_channels.contains(&dm) {
            cfg.slack.ignore_channels.push(dm);
        }
        cfg.slack.ignore_own_messages = ignore_own_messages;
    }

    save_config(&env.bridge_dir, cfg)?;
    sync_listener_if_installed(env, cfg)?;

    let notice = if enabled {
        "Saved Slack mention and self-DM settings."
    } else {
        "Disabled Slack intake."
    };
    Ok(json!({ "notice": notice }))
}

fn apply_github(
    env: &FlowEnv,
    cfg: &mut FlowConfig,
    enabled: bool,
    username: String,
    trigger_on_review_requested: bool,
    trigger_on_assigned: bool,
) -> Result<Value, StepError> {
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

    save_config(&env.bridge_dir, cfg)?;
    let notice = if enabled {
        "Saved GitHub PR review settings."
    } else {
        "Disabled GitHub PR intake."
    };
    Ok(json!({ "notice": notice }))
}

fn apply_linear(
    env: &FlowEnv,
    cfg: &mut FlowConfig,
    enabled: bool,
    team_id: String,
    label_id: String,
    label_name: String,
) -> Result<Value, StepError> {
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
            DEFAULT_LABEL_NAME.into()
        } else {
            label_name.trim().to_owned()
        };
    }

    save_config(&env.bridge_dir, cfg)?;
    let notice = if enabled {
        "Saved Linear polling settings."
    } else {
        "Disabled Linear intake."
    };
    Ok(json!({ "notice": notice }))
}

fn apply_bridge_install(env: &FlowEnv, cfg: &mut FlowConfig) -> Result<Value, StepError> {
    if cfg.swarm.project_cwd.trim().is_empty() || cfg.github.repo.trim().is_empty() {
        return Err(StepError::BadRequest(
            "Save the Workspace & roles step before installing the bridge.".into(),
        ));
    }

    let project = effective_composio_project(&env.bridge_dir, cfg);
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
    save_config(&env.bridge_dir, cfg)?;

    let listener_sh = env.bridge_dir.join("run-listener.sh");
    if !cfg.composio_project.is_empty() {
        let script = render_listener_script(cfg, &cfg.composio_project);
        std::fs::write(&listener_sh, script)
            .map_err(|e| StepError::Failed(format!("Could not write run-listener.sh: {e}")))?;
        let _ = std::fs::set_permissions(&listener_sh, std::fs::Permissions::from_mode(0o700));
    }

    if !env.probe_system {
        return Ok(json!({
            "notice": "Wrote bridge files, config.json, and prompt templates (LaunchAgents skipped in test mode)."
        }));
    }

    ensure_keychain_secret(&cfg.webhook_secret_keychain_service)?;
    let agents_dir = env.home.join("Library/LaunchAgents");
    let logs_dir = env.home.join("Library/Logs/swarm-flow");
    uninstall_legacy_agents(&agents_dir);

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

    let notice = if cfg.slack.enabled && !cfg.composio_project.is_empty() {
        install_launch_agent(
            &agents_dir,
            &logs_dir,
            LISTENER_LABEL,
            &["/bin/sh".into(), listener_sh.to_string_lossy().into_owned()],
            "flow-composio-listener",
        )?;

        "Installed and started flow-composio-bridge and flow-composio-listener."
    } else {
        let _ = uninstall_launch_agent(&agents_dir, LISTENER_LABEL);
        "Installed and started flow-composio-bridge (Slack listener disabled)."
    };

    Ok(json!({ "notice": notice }))
}

fn load_or_init_config(env: &FlowEnv) -> Result<FlowConfig, StepError> {
    let loaded = load_config(&env.bridge_dir).map_err(StepError::Failed)?;
    let mut cfg = loaded.unwrap_or_else(|| FlowConfig::default_for(env));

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
    Ok(cfg)
}

pub(super) fn apply_step(env: &FlowEnv, req: SetupRequest) -> Result<Value, StepError> {
    if matches!(req, SetupRequest::SlackAutodetect) {
        if !env.probe_system {
            return Err(StepError::Failed(
                "Auto-detect is unavailable in test mode.".into(),
            ));
        }
        let bin = load_or_init_config(env)?.composio_bin;
        return autodetect_slack(&bin);
    }

    let _guard = SETUP_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut cfg = load_or_init_config(env)?;

    match req {
        SetupRequest::ComposioProject {
            project_name,
            composio_bin,
        } => apply_composio_project(env, &mut cfg, project_name, composio_bin),

        SetupRequest::Workspace {
            project_cwd,
            repo,
            base_branch,
            slack_role,
            linear_role,
            github_role,
        } => apply_workspace(
            env,
            &mut cfg,
            project_cwd,
            repo,
            base_branch,
            (slack_role, linear_role, github_role),
        ),

        SetupRequest::Slack {
            enabled,
            team_id,
            workspace_url,
            user_id,
            mention_names,
            draft_dm_channel_id,
            ignore_own_messages,
        } => apply_slack(
            env,
            &mut cfg,
            SlackInput {
                enabled,
                team_id,
                workspace_url,
                user_id,
                mention_names,
                draft_dm_channel_id,
                ignore_own_messages,
            },
        ),

        SetupRequest::SlackAutodetect => unreachable!(),

        SetupRequest::Github {
            enabled,
            username,
            trigger_on_review_requested,
            trigger_on_assigned,
        } => apply_github(
            env,
            &mut cfg,
            enabled,
            username,
            trigger_on_review_requested,
            trigger_on_assigned,
        ),

        SetupRequest::Linear {
            enabled,
            team_id,
            label_id,
            label_name,
        } => apply_linear(env, &mut cfg, enabled, team_id, label_id, label_name),

        SetupRequest::Prompts { overwrite } => {
            let prompts_dir = env.bridge_dir.join("prompts");
            let count = write_prompts(&prompts_dir, overwrite)?;
            save_config(&env.bridge_dir, &cfg)?;
            let total = PROMPT_FILES.len();
            let notice = if count == 0 {
                format!("All {total} prompt files already exist; kept your edits.")
            } else {
                format!(
                    "Wrote {count} prompt template(s) into {}.",
                    prompts_dir.display()
                )
            };
            Ok(json!({ "notice": notice }))
        }

        SetupRequest::BridgeInstall => apply_bridge_install(env, &mut cfg),

        SetupRequest::BridgeUninstall => {
            if !env.probe_system {
                return Ok(json!({
                    "notice": "LaunchAgent uninstall skipped in test mode."
                }));
            }

            let agents_dir = env.home.join("Library/LaunchAgents");
            let b = uninstall_launch_agent(&agents_dir, BRIDGE_LABEL);
            let l = uninstall_launch_agent(&agents_dir, LISTENER_LABEL);
            uninstall_legacy_agents(&agents_dir);

            let notice = if b && l {
                "Stopped and removed Flow background LaunchAgents."
            } else {
                "Removed LaunchAgent plists, though launchctl reported a job still unloading."
            };
            Ok(json!({ "notice": notice }))
        }
    }
}
