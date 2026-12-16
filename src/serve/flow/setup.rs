//! Guided setup orchestration (`GET/POST /api/flow/setup`) for Swarm-native Flow.

mod config;
mod install;
mod probe;
mod rows;
mod steps;
#[cfg(test)]
mod tests;

use super::super::*;
use std::sync::Mutex;

#[cfg(test)]
pub(super) use config::MAX_MONITOR_CHANNELS;
pub(super) use config::{DEFAULT_HOST, DEFAULT_PORT, FlowConfig, default_pause_file, load_config};
pub(super) use install::PROMPT_FILES;
#[cfg(test)]
pub(super) use install::{BRIDGE_FILES, template_placeholders};
#[cfg(test)]
pub(super) use probe::RESEND_PR_TIMEOUT_SECS;
pub(super) use probe::{
    BridgeResendError, nudge_bridge_pump, probe_bridge_health, probe_enabled,
    request_bridge_resend_pr,
};
pub(super) use rows::read_setup;

use config::{
    RolesConfig, default_api_url, default_build_role, default_chat_role,
    default_max_concurrent_chats, default_pr_debounce_secs, default_true, save_config,
};
#[cfg(test)]
use install::RELOAD_PENDING_FILE;
use install::{
    BRIDGE_LABEL, LISTENER_LABEL, bridge_assets_current, bridge_program_args, clear_reload_pending,
    has_obsolete_bridge_files, launch_agents_dir, require_drained, uninstall_launch_agent,
    uninstall_legacy_agents, write_bridge_files, write_prompts, write_reload_pending,
};
use probe::autodetect_slack;
use steps::{
    SlackInput, apply_bridge_install, apply_composio_project, apply_github, apply_linear,
    apply_monitor, apply_slack, apply_workspace,
};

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
        #[serde(default)]
        monitor_role: Option<String>,
        #[serde(default = "default_max_concurrent_chats")]
        max_concurrent_chats: u32,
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
    Github(GithubInput),
    Linear {
        enabled: bool,
        #[serde(default)]
        team_id: String,
        #[serde(default)]
        label_id: String,
        #[serde(default)]
        label_name: String,
    },
    Monitor {
        enabled: bool,
        #[serde(default)]
        channel_ids: Vec<String>,
        #[serde(default)]
        include_patterns: Option<Vec<String>>,
        #[serde(default)]
        exclude_patterns: Option<Vec<String>>,
        #[serde(default)]
        reply_in_thread: Option<bool>,
    },
    Prompts {
        #[serde(default)]
        overwrite: bool,
    },
    BridgeInstall,
    BridgeUninstall,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::serve) struct GithubInput {
    enabled: bool,
    #[serde(default)]
    username: String,
    #[serde(default = "default_true")]
    trigger_on_review_requested: bool,
    #[serde(default = "default_true")]
    trigger_on_assigned: bool,
    #[serde(default = "default_true")]
    ignore_drafts: bool,
    #[serde(default = "default_true")]
    ignore_release_prs: bool,
    #[serde(default = "default_pr_debounce_secs")]
    debounce_secs: u64,
}

fn load_or_init_config(env: &FlowEnv) -> Result<FlowConfig, StepError> {
    let loaded = load_config(&env.bridge_dir).map_err(StepError::Failed)?;
    let mut cfg = loaded.unwrap_or_else(|| FlowConfig::default_for(env));

    cfg.pause_file = default_pause_file(&env.bridge_dir)
        .to_string_lossy()
        .into_owned();
    cfg.prompts_dir = env
        .bridge_dir
        .join("prompts")
        .to_string_lossy()
        .into_owned();
    cfg.swarm.api_url = env.swarm_api_url.clone();
    cfg.swarm.token_path = env.token_path.to_string_lossy().into_owned();

    cfg.gh_bin = cfg.effective_gh_bin();
    cfg.composio_bin = cfg.effective_composio_bin(&env.home);
    Ok(cfg)
}

fn lock_setup() -> std::sync::MutexGuard<'static, ()> {
    SETUP_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn with_config_lock(
    env: &FlowEnv,
    f: impl FnOnce(&mut FlowConfig) -> Result<Value, StepError>,
) -> Result<Value, StepError> {
    let _guard = lock_setup();
    let mut cfg = load_or_init_config(env)?;
    f(&mut cfg)
}

pub(super) fn apply_step(env: &FlowEnv, req: SetupRequest) -> Result<Value, StepError> {
    match req {
        SetupRequest::SlackAutodetect => {
            if !env.probe_system {
                return Err(StepError::Failed(
                    "Auto-detect is unavailable in test mode.".into(),
                ));
            }
            let bin = load_or_init_config(env)?.composio_bin;
            autodetect_slack(&bin)
        }

        SetupRequest::ComposioProject {
            project_name,
            composio_bin,
        } => with_config_lock(env, |cfg| {
            apply_composio_project(env, cfg, project_name, composio_bin)
        }),

        SetupRequest::Workspace {
            project_cwd,
            repo,
            base_branch,
            slack_role,
            linear_role,
            github_role,
            monitor_role,
            max_concurrent_chats,
        } => with_config_lock(env, |cfg| {
            let resolved_monitor = monitor_role
                .filter(|r| !r.trim().is_empty())
                .unwrap_or_else(|| cfg.swarm.roles.slack_monitor.clone());

            apply_workspace(
                env,
                cfg,
                project_cwd,
                repo,
                base_branch,
                RolesConfig {
                    slack_mention: slack_role,
                    linear: linear_role,
                    github_pr: github_role,
                    slack_monitor: resolved_monitor,
                },
                max_concurrent_chats,
            )
        }),

        SetupRequest::Slack {
            enabled,
            team_id,
            workspace_url,
            user_id,
            mention_names,
            draft_dm_channel_id,
            ignore_own_messages,
        } => with_config_lock(env, |cfg| {
            apply_slack(
                env,
                cfg,
                SlackInput {
                    enabled,
                    team_id,
                    workspace_url,
                    user_id,
                    mention_names,
                    draft_dm_channel_id,
                    ignore_own_messages,
                },
            )
        }),

        SetupRequest::Github(input) => with_config_lock(env, |cfg| apply_github(env, cfg, input)),

        SetupRequest::Linear {
            enabled,
            team_id,
            label_id,
            label_name,
        } => with_config_lock(env, |cfg| {
            apply_linear(env, cfg, enabled, team_id, label_id, label_name)
        }),

        SetupRequest::Monitor {
            enabled,
            channel_ids,
            include_patterns,
            exclude_patterns,
            reply_in_thread,
        } => with_config_lock(env, |cfg| {
            apply_monitor(
                env,
                cfg,
                enabled,
                channel_ids,
                include_patterns,
                exclude_patterns,
                reply_in_thread,
            )
        }),

        SetupRequest::Prompts { overwrite } => with_config_lock(env, |cfg| {
            let prompts_dir = env.bridge_dir.join("prompts");
            let count = write_prompts(&prompts_dir, overwrite)?;
            save_config(&env.bridge_dir, cfg)?;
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
        }),

        SetupRequest::BridgeInstall => with_config_lock(env, |cfg| apply_bridge_install(env, cfg)),

        SetupRequest::BridgeUninstall => with_config_lock(env, |_cfg| {
            if !env.probe_system {
                return Ok(json!({
                    "notice": "LaunchAgent uninstall skipped in test mode."
                }));
            }

            let agents_dir = launch_agents_dir(&env.home);
            let b = uninstall_launch_agent(&agents_dir, BRIDGE_LABEL);
            let l = uninstall_launch_agent(&agents_dir, LISTENER_LABEL);
            uninstall_legacy_agents(&agents_dir);

            let notice = if b && l {
                "Stopped and removed Flow background LaunchAgents."
            } else {
                "Removed LaunchAgent plists, though launchctl reported a job still unloading."
            };
            Ok(json!({ "notice": notice }))
        }),
    }
}

/// Syncs an already-loaded Flow bridge when on-disk assets differ from this build's bundle.
pub(super) fn sync_installed_bridge_with(
    env: &FlowEnv,
    inspect_loaded: impl FnOnce(&str) -> Result<Option<Vec<String>>, String>,
    reload: impl FnOnce(&str) -> Result<(), String>,
) -> Result<bool, String> {
    let _guard = lock_setup();

    let Some(loaded_args) = inspect_loaded(BRIDGE_LABEL)? else {
        return Ok(false);
    };
    if loaded_args != bridge_program_args(&env.bridge_dir) {
        return Ok(false);
    }

    let Some(cfg) = load_config(&env.bridge_dir)? else {
        return Ok(false);
    };
    if !cfg.has_workspace()
        || has_obsolete_bridge_files(&env.bridge_dir)
        || bridge_assets_current(&env.bridge_dir)
    {
        return Ok(false);
    }

    let step_msg = |err| match err {
        StepError::BadRequest(msg) | StepError::Failed(msg) => msg,
    };
    require_drained(&env.bridge_dir).map_err(step_msg)?;
    write_reload_pending(&env.bridge_dir).map_err(step_msg)?;
    write_bridge_files(&env.bridge_dir).map_err(step_msg)?;
    reload(BRIDGE_LABEL)?;
    clear_reload_pending(&env.bridge_dir);
    Ok(true)
}

pub(super) fn sync_installed_bridge(env: &FlowEnv) -> Result<bool, String> {
    if !cfg!(target_os = "macos") || !env.probe_system {
        return Ok(false);
    }
    sync_installed_bridge_with(
        env,
        swarm::hud::loaded_job_args,
        swarm::hud::kickstart_restart,
    )
}
