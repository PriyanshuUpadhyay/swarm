//! Step handlers for `POST /api/flow/setup`.

use super::config::{
    DEFAULT_LABEL_NAME, FlowConfig, MAX_MONITOR_CHANNELS, RolesConfig, effective_composio_project,
    is_draft_dm_channel, save_config, validate_branch, validate_monitor_channel_id,
    validate_project_name, validate_repo, validate_role, validate_safe_path,
};
use super::install::{
    BRIDGE_LABEL, LISTENER_LABEL, bridge_program_args, clear_reload_pending,
    ensure_keychain_secret, install_launch_agent, install_listener_agent, launch_agents_dir,
    logs_dir, prepare_upgrade, uninstall_launch_agent, uninstall_legacy_agents, write_bridge_files,
    write_listener_script, write_prompts, write_reload_pending,
};
use super::probe::probe_gh_user;
use super::{FlowEnv, GithubInput, StepError};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub(super) struct SlackInput {
    pub(super) enabled: bool,
    pub(super) team_id: String,
    pub(super) workspace_url: String,
    pub(super) user_id: String,
    pub(super) mention_names: Vec<String>,
    pub(super) draft_dm_channel_id: String,
    pub(super) ignore_own_messages: bool,
}

fn sync_listener_if_installed(env: &FlowEnv, cfg: &FlowConfig) -> Result<(), StepError> {
    let listener_sh = env.bridge_dir.join("run-listener.sh");
    let project = effective_composio_project(&env.bridge_dir, cfg);

    if !project.is_empty() && listener_sh.is_file() {
        write_listener_script(&env.bridge_dir, cfg, &project)?;
    }
    if !env.probe_system {
        return Ok(());
    }

    let agents_dir = launch_agents_dir(&env.home);
    let listener_plist = swarm::hud::plist_path_for(&agents_dir, LISTENER_LABEL);
    if cfg.slack.enabled && !project.is_empty() && listener_plist.is_file() {
        install_listener_agent(&env.home, &listener_sh)?;
    } else if !cfg.slack.enabled && listener_plist.is_file() {
        let _ = uninstall_launch_agent(&agents_dir, LISTENER_LABEL);
    }

    Ok(())
}

pub(super) fn apply_composio_project(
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

pub(super) fn apply_workspace(
    env: &FlowEnv,
    cfg: &mut FlowConfig,
    project_cwd: String,
    repo: String,
    base_branch: String,
    roles: RolesConfig,
    max_concurrent_chats: u32,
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
    cfg.swarm.roles.slack_mention = validate_role(&roles.slack_mention)?;
    cfg.swarm.roles.linear = validate_role(&roles.linear)?;
    cfg.swarm.roles.github_pr = validate_role(&roles.github_pr)?;
    cfg.swarm.roles.slack_monitor = validate_role(&roles.slack_monitor)?;
    cfg.swarm.max_concurrent_chats = max_concurrent_chats;

    save_config(&env.bridge_dir, cfg)?;
    Ok(json!({ "notice": "Saved target workspace and Swarm roles." }))
}

pub(super) fn apply_slack(
    env: &FlowEnv,
    cfg: &mut FlowConfig,
    input: SlackInput,
) -> Result<Value, StepError> {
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
            || !is_draft_dm_channel(&draft_dm_channel_id)
        {
            return Err(StepError::BadRequest(
                "Enter a Slack team ID, user ID, and self-DM channel ID that starts with D.".into(),
            ));
        }

        let prev_dm = cfg.slack.draft_dm_channel_id.clone();
        let dm = draft_dm_channel_id.trim().to_owned();
        cfg.slack.team_id = team_id.trim().to_owned();
        cfg.slack.workspace_url = workspace_url.trim().trim_end_matches('/').to_owned();
        cfg.slack.user_id = user_id.trim().to_owned();
        cfg.slack.mention_names = clean_unique_strings(mention_names);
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

pub(super) fn apply_github(
    env: &FlowEnv,
    cfg: &mut FlowConfig,
    input: GithubInput,
) -> Result<Value, StepError> {
    cfg.github.enabled = input.enabled;
    let trimmed = input.username.trim();
    if !trimmed.is_empty() {
        cfg.github.username = trimmed.to_owned();
    } else if input.enabled
        && env.probe_system
        && let Some(login) = probe_gh_user(&cfg.gh_bin)
    {
        cfg.github.username = login;
    }

    cfg.github.trigger_on_review_requested = input.trigger_on_review_requested;
    cfg.github.trigger_on_assigned = input.trigger_on_assigned;
    cfg.github.ignore_drafts = input.ignore_drafts;
    cfg.github.ignore_release_prs = input.ignore_release_prs;
    cfg.github.debounce_secs = input.debounce_secs;

    save_config(&env.bridge_dir, cfg)?;
    let notice = if input.enabled {
        "Saved GitHub PR review settings."
    } else {
        "Disabled GitHub PR intake."
    };
    Ok(json!({ "notice": notice }))
}

pub(super) fn apply_linear(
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

fn clean_unique_strings(items: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in items {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn clean_monitor_patterns(patterns: Vec<String>) -> Result<Vec<String>, StepError> {
    if patterns.iter().any(|pattern| pattern.contains(',')) {
        return Err(StepError::BadRequest(
            "Monitoring keywords cannot contain commas. Send each keyword separately.".into(),
        ));
    }
    Ok(clean_unique_strings(patterns))
}

pub(super) fn apply_monitor(
    env: &FlowEnv,
    cfg: &mut FlowConfig,
    enabled: bool,
    channel_ids: Vec<String>,
    include_patterns: Option<Vec<String>>,
    exclude_patterns: Option<Vec<String>>,
    reply_in_thread: Option<bool>,
) -> Result<Value, StepError> {
    cfg.monitor.enabled = enabled;
    if enabled {
        let mut valid_channels = Vec::new();
        for raw in clean_unique_strings(channel_ids) {
            valid_channels.push(validate_monitor_channel_id(&raw)?);
        }

        if valid_channels.is_empty() {
            return Err(StepError::BadRequest(
                "When Monitoring channels are enabled, add at least one Slack channel ID (C...)."
                    .into(),
            ));
        }
        if valid_channels.len() > MAX_MONITOR_CHANNELS {
            return Err(StepError::BadRequest(format!(
                "Monitoring supports at most {MAX_MONITOR_CHANNELS} channels."
            )));
        }

        cfg.monitor.channel_ids = valid_channels;
        if let Some(includes) = include_patterns {
            cfg.monitor.include_patterns = clean_monitor_patterns(includes)?;
        }
        if let Some(excludes) = exclude_patterns {
            cfg.monitor.exclude_patterns = clean_monitor_patterns(excludes)?;
        }
        if let Some(reply) = reply_in_thread {
            cfg.monitor.reply_in_thread = reply;
        }
    }

    save_config(&env.bridge_dir, cfg)?;
    let notice = if enabled {
        "Saved Slack monitoring channel RCA settings."
    } else {
        "Disabled Slack monitoring channel intake."
    };
    Ok(json!({ "notice": notice }))
}

pub(super) fn apply_bridge_install(
    env: &FlowEnv,
    cfg: &mut FlowConfig,
) -> Result<Value, StepError> {
    if !cfg.has_workspace() {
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

    prepare_upgrade(env)?;

    let agents_dir = launch_agents_dir(&env.home);
    let listener_sh = refresh_bridge_assets(env, cfg, || {
        if !env.probe_system {
            return Ok(());
        }
        ensure_keychain_secret(&cfg.webhook_secret_keychain_service)?;
        uninstall_legacy_agents(&agents_dir);
        install_launch_agent(
            &agents_dir,
            &logs_dir(&env.home),
            BRIDGE_LABEL,
            &bridge_program_args(&env.bridge_dir),
            "flow-composio-bridge",
        )
    })?;

    if !env.probe_system {
        return Ok(json!({
            "notice": "Wrote bridge files, config.json, and prompt templates (LaunchAgents skipped in test mode)."
        }));
    }

    let notice = if cfg.slack.enabled
        && let Some(sh) = listener_sh.as_deref()
    {
        install_listener_agent(&env.home, sh)?;
        "Installed and started flow-composio-bridge and flow-composio-listener."
    } else {
        let _ = uninstall_launch_agent(&agents_dir, LISTENER_LABEL);
        "Installed and started flow-composio-bridge (Slack listener disabled)."
    };

    Ok(json!({ "notice": notice }))
}

pub(super) fn refresh_bridge_assets(
    env: &FlowEnv,
    cfg: &FlowConfig,
    install_bridge: impl FnOnce() -> Result<(), StepError>,
) -> Result<Option<PathBuf>, StepError> {
    write_reload_pending(&env.bridge_dir)?;
    write_bridge_files(&env.bridge_dir)?;
    let _ = write_prompts(&env.bridge_dir.join("prompts"), false)?;
    save_config(&env.bridge_dir, cfg)?;

    let listener_sh = if !cfg.composio_project.is_empty() {
        Some(write_listener_script(
            &env.bridge_dir,
            cfg,
            &cfg.composio_project,
        )?)
    } else {
        None
    };

    install_bridge()?;
    clear_reload_pending(&env.bridge_dir);
    Ok(listener_sh)
}
