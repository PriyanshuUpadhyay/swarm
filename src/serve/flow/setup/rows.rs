//! Setup row projection and prefill payload for `GET /api/flow/setup`.

use super::FlowEnv;
use super::config::{FlowConfig, effective_composio_project, is_draft_dm_channel, load_config};
use super::install::{
    LISTENER_LABEL, PROMPT_FILES, bridge_assets_current, inspect_prompt_templates,
};
use super::probe::{
    ComposioCliState, probe_bridge_health, probe_composio_cli, probe_gh_user,
    probe_keychain_secret, probe_launchd_running,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

#[derive(Serialize)]
pub(in crate::serve::flow) struct SetupPrefill {
    pub(in crate::serve::flow) composio_bin: String,
    pub(in crate::serve::flow) composio_project: String,
    pub(in crate::serve::flow) project_cwd: String,
    pub(in crate::serve::flow) repo: String,
    pub(in crate::serve::flow) base_branch: String,
    pub(in crate::serve::flow) slack_role: String,
    pub(in crate::serve::flow) linear_role: String,
    pub(in crate::serve::flow) github_role: String,
    pub(in crate::serve::flow) monitor_role: String,
    pub(in crate::serve::flow) max_concurrent_chats: u32,
    pub(in crate::serve::flow) slack_enabled: bool,
    pub(in crate::serve::flow) slack_team_id: String,
    pub(in crate::serve::flow) slack_workspace_url: String,
    pub(in crate::serve::flow) slack_user_id: String,
    pub(in crate::serve::flow) slack_mention_names: String,
    pub(in crate::serve::flow) slack_draft_dm_channel_id: String,
    pub(in crate::serve::flow) slack_ignore_own_messages: bool,
    pub(in crate::serve::flow) github_enabled: bool,
    pub(in crate::serve::flow) github_username: String,
    pub(in crate::serve::flow) github_trigger_on_review_requested: bool,
    pub(in crate::serve::flow) github_trigger_on_assigned: bool,
    pub(in crate::serve::flow) github_ignore_drafts: bool,
    pub(in crate::serve::flow) github_ignore_release_prs: bool,
    pub(in crate::serve::flow) github_debounce_secs: u64,
    pub(in crate::serve::flow) github_poll_interval_secs: u64,
    pub(in crate::serve::flow) linear_enabled: bool,
    pub(in crate::serve::flow) linear_team_id: String,
    pub(in crate::serve::flow) linear_label_id: String,
    pub(in crate::serve::flow) linear_label_name: String,
    pub(in crate::serve::flow) linear_poll_interval_secs: u64,
    pub(in crate::serve::flow) monitor_enabled: bool,
    pub(in crate::serve::flow) monitor_channel_ids: String,
    pub(in crate::serve::flow) monitor_include_patterns: String,
    pub(in crate::serve::flow) monitor_exclude_patterns: String,
    pub(in crate::serve::flow) monitor_reply_in_thread: bool,
    pub(in crate::serve::flow) monitor_poll_interval_secs: u64,
    pub(in crate::serve::flow) prompts_dir: String,
    pub(in crate::serve::flow) prompt_files: Vec<String>,
}

fn row_json(
    id: &str,
    title: &str,
    state: &str,
    detail: impl Into<String>,
    action: (&str, &str),
) -> Value {
    let (step, label) = action;
    json!({
        "id": id,
        "title": title,
        "state": state,
        "detail": detail.into(),
        "action": { "step": step, "label": label },
    })
}

struct LiveProbes {
    composio: ComposioCliState,
    gh_login: Option<String>,
    bridge_ok: bool,
    listener_ok: bool,
    keychain_ok: bool,
}

fn run_probes(
    env: &FlowEnv,
    cfg: &FlowConfig,
    has_config: bool,
    composio_bin: &str,
    gh_bin: &str,
) -> LiveProbes {
    if !env.probe_system {
        return LiveProbes {
            composio: ComposioCliState::Missing,
            gh_login: None,
            bridge_ok: env.bridge_dir.join("bridge.py").is_file(),
            listener_ok: env.bridge_dir.join("run-listener.sh").is_file(),
            keychain_ok: false,
        };
    }

    std::thread::scope(|s| {
        let h_comp = s.spawn(|| probe_composio_cli(composio_bin));
        let h_gh = s.spawn(|| probe_gh_user(gh_bin));
        let h_bridge =
            s.spawn(|| has_config && probe_bridge_health(&cfg.listen_host, cfg.listen_port));
        let h_listener = s.spawn(|| has_config && probe_launchd_running(LISTENER_LABEL));
        let h_key = s.spawn(|| probe_keychain_secret(&cfg.webhook_secret_keychain_service));

        LiveProbes {
            composio: h_comp.join().unwrap_or(ComposioCliState::Missing),
            gh_login: h_gh.join().unwrap_or(None),
            bridge_ok: h_bridge.join().unwrap_or(false),
            listener_ok: h_listener.join().unwrap_or(false),
            keychain_ok: h_key.join().unwrap_or(false),
        }
    })
}

fn composio_cli_row(state: &ComposioCliState) -> Value {
    const TITLE: &str = "1. Composio CLI";
    match state {
        ComposioCliState::Ready(detail) => row_json(
            "composio_cli",
            TITLE,
            "ok",
            detail,
            ("composio_cli", "Guide"),
        ),
        ComposioCliState::Unauthenticated(detail) => row_json(
            "composio_cli",
            TITLE,
            "needs_action",
            detail,
            ("composio_cli", "Sign in"),
        ),
        ComposioCliState::Error(detail) => row_json(
            "composio_cli",
            TITLE,
            "needs_action",
            detail,
            ("composio_cli", "Guide"),
        ),
        ComposioCliState::Missing => row_json(
            "composio_cli",
            TITLE,
            "needs_action",
            "Install the Composio CLI and sign in (no Slack app or public server needed)",
            ("composio_cli", "Install guide"),
        ),
    }
}

fn composio_project_row(project: &str) -> Value {
    const TITLE: &str = "2. Composio project & Slack trigger";
    if !project.is_empty() {
        return row_json(
            "composio_project",
            TITLE,
            "ok",
            format!("Project {project} · trigger SLACK_CHANNEL_MESSAGE_RECEIVED"),
            ("composio_project", "Edit"),
        );
    }

    row_json(
        "composio_project",
        TITLE,
        "needs_action",
        "Link a Composio developer project and create the Slack channel mention trigger",
        ("composio_project", "Set up"),
    )
}

fn workspace_row(cfg: &FlowConfig, config_err: Option<&str>) -> (bool, Value) {
    const TITLE: &str = "3. Workspace & Swarm roles";
    if let Some(err) = config_err {
        return (
            false,
            row_json(
                "workspace",
                TITLE,
                "needs_action",
                err,
                ("workspace", "Inspect"),
            ),
        );
    }

    let ws_ok = cfg.has_workspace() && Path::new(&cfg.swarm.project_cwd).is_dir();

    if ws_ok {
        let detail = format!(
            "{} · {} ({}) · roles {}/{}/{}/{}",
            cfg.github.repo,
            cfg.swarm.project_cwd,
            cfg.github.base_branch,
            cfg.swarm.roles.slack_mention,
            cfg.swarm.roles.slack_monitor,
            cfg.swarm.roles.linear,
            cfg.swarm.roles.github_pr
        );

        return (
            true,
            row_json("workspace", TITLE, "ok", detail, ("workspace", "Edit")),
        );
    }

    (
        false,
        row_json(
            "workspace",
            TITLE,
            "needs_action",
            "Choose the Swarm checkout, GitHub owner/repo, base branch, and Chair roles",
            ("workspace", "Configure"),
        ),
    )
}

fn slack_row(cfg: &FlowConfig) -> (bool, Value) {
    const TITLE: &str = "4. Slack mentions & self-DM";
    if !cfg.slack.enabled {
        return (
            true,
            row_json("slack", TITLE, "ok", "Disabled", ("slack", "Edit")),
        );
    }

    let ok = !cfg.slack.team_id.is_empty()
        && !cfg.slack.user_id.is_empty()
        && is_draft_dm_channel(&cfg.slack.draft_dm_channel_id);

    if ok {
        let detail = format!(
            "Team {} · user {} · drafts to DM {}",
            cfg.slack.team_id, cfg.slack.user_id, cfg.slack.draft_dm_channel_id
        );
        return (
            true,
            row_json("slack", TITLE, "ok", detail, ("slack", "Edit")),
        );
    }

    (
        false,
        row_json(
            "slack",
            TITLE,
            "needs_action",
            "Set your Slack team ID, user ID, mention keywords, and private self-DM channel",
            ("slack", "Configure"),
        ),
    )
}

fn github_row(cfg: &FlowConfig, gh_login: Option<&str>) -> Value {
    const TITLE: &str = "5. GitHub PR reviews";
    if !cfg.github.enabled {
        return row_json("github", TITLE, "ok", "Disabled", ("github", "Edit"));
    }

    let user = if !cfg.github.username.is_empty() {
        Some(cfg.github.username.as_str())
    } else {
        gh_login
    };

    let Some(user) = user else {
        return row_json(
            "github",
            TITLE,
            "needs_action",
            "Sign in with gh auth login and save your GitHub review settings",
            ("github", "Configure"),
        );
    };

    let mut triggers = Vec::new();
    if cfg.github.trigger_on_review_requested {
        triggers.push("review-requested");
    }
    if cfg.github.trigger_on_assigned {
        triggers.push("assigned");
    }
    let trigger_text = if triggers.is_empty() {
        "no triggers selected".into()
    } else {
        triggers.join(" + ")
    };

    row_json(
        "github",
        TITLE,
        "ok",
        format!(
            "gh @{user} · {trigger_text} (every {} s)",
            cfg.github_poll_interval_secs
        ),
        ("github", "Edit"),
    )
}

fn linear_row(cfg: &FlowConfig) -> Value {
    const TITLE: &str = "6. Linear intake (optional)";
    let poll = cfg.linear_poll_interval_secs;
    if !cfg.linear.enabled {
        return row_json(
            "linear",
            TITLE,
            "ok",
            format!("Optional · disabled (polls every {poll} s via Composio when enabled)"),
            ("linear", "Enable"),
        );
    }

    if !cfg.linear.team_id.is_empty() && !cfg.linear.label_id.is_empty() {
        let lbl = if cfg.linear.label_name.is_empty() {
            &cfg.linear.label_id
        } else {
            &cfg.linear.label_name
        };
        return row_json(
            "linear",
            TITLE,
            "ok",
            format!(
                "Team {} · label {lbl} (read-only {poll} s poll)",
                cfg.linear.team_id
            ),
            ("linear", "Edit"),
        );
    }

    row_json(
        "linear",
        TITLE,
        "needs_action",
        "Enabled, but team ID or trigger label ID is missing",
        ("linear", "Configure"),
    )
}

fn monitor_row(cfg: &FlowConfig) -> Value {
    const TITLE: &str = "7. Monitoring channels (optional)";
    let poll = cfg.monitor_poll_interval_secs;
    if !cfg.monitor.enabled {
        return row_json(
            "monitor",
            TITLE,
            "ok",
            format!("Optional · disabled (polls Slack alert channels every {poll} s via Composio)"),
            ("monitor", "Enable"),
        );
    }

    if cfg.monitor.channel_ids.is_empty() {
        return row_json(
            "monitor",
            TITLE,
            "needs_action",
            "Enabled, but no Slack monitoring channel ID is configured",
            ("monitor", "Configure"),
        );
    }

    if !cfg.slack.deliver_to_draft_dm || !is_draft_dm_channel(&cfg.slack.draft_dm_channel_id) {
        let detail = if cfg.slack.deliver_to_draft_dm {
            "Set up private replies, errors and input requests in Slack mentions & self-DM."
        } else {
            "Private replies are off. Set slack.deliver_to_draft_dm to true in config.json"
        };

        return row_json(
            "monitor",
            TITLE,
            "needs_action",
            detail,
            ("monitor", "Edit"),
        );
    }

    let mode = if cfg.monitor.reply_in_thread {
        "auto-replies in thread"
    } else {
        "self-DM only"
    };

    row_json(
        "monitor",
        TITLE,
        "ok",
        format!(
            "Channels {} · {mode} ({poll} s poll)",
            cfg.monitor.channel_ids.join(", ")
        ),
        ("monitor", "Edit"),
    )
}

fn prompts_row(prompts_dir: &Path) -> Value {
    const TITLE: &str = "8. Multi-agent prompts";
    let issues = inspect_prompt_templates(prompts_dir);

    if !issues.missing.is_empty() || !issues.unreadable.is_empty() {
        let mut details = Vec::new();
        if !issues.missing.is_empty() {
            details.push(format!(
                "Missing prompt files: {}",
                issues.missing.join(", ")
            ));
        }
        if !issues.unreadable.is_empty() {
            details.push(format!(
                "Unreadable prompt files: {}",
                issues.unreadable.join(", ")
            ));
        }
        if !issues.unknown.is_empty() {
            details.push(format!(
                "Unknown prompt placeholders: {}",
                issues.unknown.join(", ")
            ));
        }

        let label = if issues.unreadable.is_empty() && issues.unknown.is_empty() {
            "Write defaults"
        } else {
            "Review / reset"
        };

        return row_json(
            "prompts",
            TITLE,
            "needs_action",
            details.join(" · "),
            ("prompts", label),
        );
    }

    if !issues.unknown.is_empty() {
        return row_json(
            "prompts",
            TITLE,
            "ok",
            format!(
                "Unknown prompt placeholders: {} · Editable prompts in {}",
                issues.unknown.join(", "),
                prompts_dir.display()
            ),
            ("prompts", "Review / reset"),
        );
    }

    row_json(
        "prompts",
        TITLE,
        "ok",
        format!(
            "Editable Chair -> Coder -> Checker -> Reviewer prompts in {}",
            prompts_dir.display()
        ),
        ("prompts", "Manage"),
    )
}

fn bridge_row(
    env: &FlowEnv,
    cfg: &FlowConfig,
    probes: &LiveProbes,
    ready_to_install: bool,
) -> Value {
    const TITLE: &str = "9. Bridge & listener";
    let current = bridge_assets_current(&env.bridge_dir);

    if probes.bridge_ok && (!cfg.slack.enabled || probes.listener_ok) && current {
        let listener_state = if probes.listener_ok {
            "running"
        } else {
            "idle"
        };

        return row_json(
            "bridge",
            TITLE,
            "ok",
            format!(
                "Bridge listening on http://{}:{} · listener {listener_state}",
                cfg.listen_host, cfg.listen_port
            ),
            ("bridge_install", "Restart / manage"),
        );
    }

    if !ready_to_install {
        return row_json(
            "bridge",
            TITLE,
            "waiting",
            "Finish workspace and Slack/Composio project steps first",
            ("bridge_install", "Install & start"),
        );
    }

    let mut issues = Vec::new();
    if !current {
        issues.push("bridge update available");
    }
    if env.probe_system && !probes.keychain_ok {
        issues.push("signing secret");
    }
    if !probes.bridge_ok {
        issues.push("bridge stopped");
    }
    if cfg.slack.enabled && !probes.listener_ok {
        issues.push("listener stopped");
    }

    row_json(
        "bridge",
        TITLE,
        "needs_action",
        format!("Needs action ({})", issues.join(", ")),
        ("bridge_install", "Install & start"),
    )
}

fn build_prefill(
    cfg: &FlowConfig,
    composio_bin: String,
    project: String,
    github_username: String,
    prompts_dir: &Path,
) -> SetupPrefill {
    SetupPrefill {
        composio_bin,
        composio_project: project,
        project_cwd: cfg.swarm.project_cwd.clone(),
        repo: cfg.github.repo.clone(),
        base_branch: cfg.github.base_branch.clone(),
        slack_role: cfg.swarm.roles.slack_mention.clone(),
        linear_role: cfg.swarm.roles.linear.clone(),
        github_role: cfg.swarm.roles.github_pr.clone(),
        monitor_role: cfg.swarm.roles.slack_monitor.clone(),
        max_concurrent_chats: cfg.swarm.max_concurrent_chats,

        slack_enabled: cfg.slack.enabled,
        slack_team_id: cfg.slack.team_id.clone(),
        slack_workspace_url: cfg.slack.workspace_url.clone(),
        slack_user_id: cfg.slack.user_id.clone(),
        slack_mention_names: cfg.slack.mention_names.join(", "),
        slack_draft_dm_channel_id: cfg.slack.draft_dm_channel_id.clone(),
        slack_ignore_own_messages: cfg.slack.ignore_own_messages,

        github_enabled: cfg.github.enabled,
        github_username,
        github_trigger_on_review_requested: cfg.github.trigger_on_review_requested,
        github_trigger_on_assigned: cfg.github.trigger_on_assigned,
        github_ignore_drafts: cfg.github.ignore_drafts,
        github_ignore_release_prs: cfg.github.ignore_release_prs,
        github_debounce_secs: cfg.github.debounce_secs,
        github_poll_interval_secs: cfg.github_poll_interval_secs,

        linear_enabled: cfg.linear.enabled,
        linear_team_id: cfg.linear.team_id.clone(),
        linear_label_id: cfg.linear.label_id.clone(),
        linear_label_name: cfg.linear.label_name.clone(),
        linear_poll_interval_secs: cfg.linear_poll_interval_secs,

        monitor_enabled: cfg.monitor.enabled,
        monitor_channel_ids: cfg.monitor.channel_ids.join(", "),
        monitor_include_patterns: cfg.monitor.include_patterns.join(", "),
        monitor_exclude_patterns: cfg.monitor.exclude_patterns.join(", "),
        monitor_reply_in_thread: cfg.monitor.reply_in_thread,
        monitor_poll_interval_secs: cfg.monitor_poll_interval_secs,

        prompts_dir: prompts_dir.to_string_lossy().into_owned(),
        prompt_files: PROMPT_FILES
            .iter()
            .map(|(name, _)| (*name).into())
            .collect(),
    }
}

pub(in crate::serve::flow) fn read_setup(env: &FlowEnv) -> Value {
    let (existing, config_err) = match load_config(&env.bridge_dir) {
        Ok(cfg) => (cfg, None),
        Err(err) => (None, Some(err)),
    };
    let cfg = existing
        .clone()
        .unwrap_or_else(|| FlowConfig::default_for(env));

    let project = effective_composio_project(&env.bridge_dir, &cfg);
    let composio_bin = cfg.effective_composio_bin(&env.home);
    let gh_bin = cfg.effective_gh_bin();

    let probes = run_probes(env, &cfg, existing.is_some(), &composio_bin, &gh_bin);
    let (ws_ok, row_workspace) = workspace_row(&cfg, config_err.as_deref());
    let (slack_ok, row_slack) = slack_row(&cfg);
    let prompts_dir = if cfg.prompts_dir.is_empty() {
        env.bridge_dir.join("prompts")
    } else {
        PathBuf::from(&cfg.prompts_dir)
    };
    let ready_to_install =
        config_err.is_none() && ws_ok && (!cfg.slack.enabled || (!project.is_empty() && slack_ok));

    let github_username = if cfg.github.username.is_empty() {
        probes.gh_login.clone().unwrap_or_default()
    } else {
        cfg.github.username.clone()
    };

    let prefill = build_prefill(
        &cfg,
        composio_bin,
        project.clone(),
        github_username,
        &prompts_dir,
    );

    json!({
        "rows": [
            composio_cli_row(&probes.composio),
            composio_project_row(&project),
            row_workspace,
            row_slack,
            github_row(&cfg, probes.gh_login.as_deref()),
            linear_row(&cfg),
            monitor_row(&cfg),
            prompts_row(&prompts_dir),
            bridge_row(env, &cfg, &probes, ready_to_install),
        ],
        "prefill": prefill,
    })
}
