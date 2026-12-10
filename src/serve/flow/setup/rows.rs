//! Setup row projection and prefill payload for `GET /api/flow/setup`.

use super::FlowEnv;
use super::config::{
    FlowConfig, detect_composio_bin, detect_gh_bin, effective_composio_project, load_config,
};
use super::install::{LISTENER_LABEL, PROMPT_FILES};
use super::probe::{
    probe_bridge_health, probe_composio_cli, probe_gh_user, probe_keychain_secret,
    probe_launchd_running,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn row_json(
    id: &str,
    state: &str,
    detail: impl Into<String>,
    action: Option<(&str, &str)>,
) -> Value {
    json!({
        "id": id,
        "state": state,
        "detail": detail.into(),
        "action": action.map(|(step, label)| json!({ "step": step, "label": label })),
    })
}

pub(in crate::serve::flow) fn read_setup(env: &FlowEnv) -> Value {
    let existing = load_config(&env.bridge_dir);
    let cfg = existing
        .clone()
        .unwrap_or_else(|| FlowConfig::default_for(env));
    let project = effective_composio_project(&env.bridge_dir, &cfg);
    let composio_bin = if cfg.composio_bin.trim().is_empty() {
        detect_composio_bin(&env.home)
    } else {
        cfg.composio_bin.clone()
    };
    let gh_bin = if cfg.gh_bin.trim().is_empty() {
        detect_gh_bin()
    } else {
        cfg.gh_bin.clone()
    };

    let (composio_installed, composio_authed, composio_detail) = if env.probe_system {
        probe_composio_cli(&composio_bin)
    } else {
        (false, false, "Not probed in test mode".into())
    };
    let gh_login = if env.probe_system {
        probe_gh_user(&gh_bin)
    } else {
        None
    };

    let row_composio_cli = if composio_authed {
        row_json(
            "composio_cli",
            "ok",
            composio_detail,
            Some(("composio_cli", "Guide")),
        )
    } else if composio_installed {
        row_json(
            "composio_cli",
            "needs_action",
            composio_detail,
            Some(("composio_cli", "Sign in")),
        )
    } else {
        row_json(
            "composio_cli",
            "needs_action",
            "Install the Composio CLI and sign in (no Slack app or public server needed)",
            Some(("composio_cli", "Install guide")),
        )
    };

    let row_composio_project = if !project.is_empty() {
        row_json(
            "composio_project",
            "ok",
            format!("Project {project} · trigger SLACK_CHANNEL_MESSAGE_RECEIVED"),
            Some(("composio_project", "Edit")),
        )
    } else {
        row_json(
            "composio_project",
            "needs_action",
            "Link a Composio developer project and create the Slack channel mention trigger",
            Some(("composio_project", "Set up")),
        )
    };

    let ws_ok = !cfg.swarm.project_cwd.trim().is_empty()
        && Path::new(&cfg.swarm.project_cwd).is_dir()
        && !cfg.github.repo.trim().is_empty();
    let row_workspace = if ws_ok {
        row_json(
            "workspace",
            "ok",
            format!(
                "{} · {} ({}) · roles {}/{}/{}",
                cfg.github.repo,
                cfg.swarm.project_cwd,
                cfg.github.base_branch,
                cfg.swarm.roles.slack_mention,
                cfg.swarm.roles.linear,
                cfg.swarm.roles.github_pr
            ),
            Some(("workspace", "Edit")),
        )
    } else {
        row_json(
            "workspace",
            "needs_action",
            "Choose the Swarm checkout, GitHub owner/repo, base branch, and Chair roles",
            Some(("workspace", "Configure")),
        )
    };

    let slack_ok = !cfg.slack.enabled
        || (!cfg.slack.team_id.is_empty()
            && !cfg.slack.user_id.is_empty()
            && !cfg.slack.draft_dm_channel_id.is_empty());
    let row_slack = if !cfg.slack.enabled {
        row_json("slack", "ok", "Disabled", Some(("slack", "Edit")))
    } else if slack_ok {
        row_json(
            "slack",
            "ok",
            format!(
                "Team {} · user {} · drafts to DM {}",
                cfg.slack.team_id, cfg.slack.user_id, cfg.slack.draft_dm_channel_id
            ),
            Some(("slack", "Edit")),
        )
    } else {
        row_json(
            "slack",
            "needs_action",
            "Set your Slack team ID, user ID, mention keywords, and private self-DM channel",
            Some(("slack", "Configure")),
        )
    };

    let effective_gh_user = if !cfg.github.username.is_empty() {
        Some(cfg.github.username.clone())
    } else {
        gh_login.clone()
    };
    let row_github = if !cfg.github.enabled {
        row_json("github", "ok", "Disabled", Some(("github", "Edit")))
    } else if let Some(user) = effective_gh_user {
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
            "ok",
            format!("gh @{user} · {trigger_text}"),
            Some(("github", "Edit")),
        )
    } else {
        row_json(
            "github",
            "needs_action",
            "Sign in with gh auth login and save your GitHub review settings",
            Some(("github", "Configure")),
        )
    };

    let row_linear = if !cfg.linear.enabled {
        row_json(
            "linear",
            "ok",
            "Optional · disabled (polls every 60 s via Composio when enabled)",
            Some(("linear", "Enable")),
        )
    } else if !cfg.linear.team_id.is_empty() && !cfg.linear.label_id.is_empty() {
        let lbl = if cfg.linear.label_name.is_empty() {
            &cfg.linear.label_id
        } else {
            &cfg.linear.label_name
        };
        row_json(
            "linear",
            "ok",
            format!(
                "Team {} · label {lbl} (read-only 60 s poll)",
                cfg.linear.team_id
            ),
            Some(("linear", "Edit")),
        )
    } else {
        row_json(
            "linear",
            "needs_action",
            "Enabled, but team ID or trigger label ID is missing",
            Some(("linear", "Configure")),
        )
    };

    let prompts_dir = if cfg.prompts_dir.is_empty() {
        env.bridge_dir.join("prompts")
    } else {
        PathBuf::from(&cfg.prompts_dir)
    };
    let missing_prompts: Vec<&str> = PROMPT_FILES
        .iter()
        .filter(|(name, _)| !prompts_dir.join(name).is_file())
        .map(|(name, _)| *name)
        .collect();
    let row_prompts = if missing_prompts.is_empty() {
        row_json(
            "prompts",
            "ok",
            format!(
                "Editable Chair -> Coder -> Checker -> Reviewer prompts in {}",
                prompts_dir.display()
            ),
            Some(("prompts", "Manage")),
        )
    } else {
        row_json(
            "prompts",
            "needs_action",
            format!("Missing prompt files: {}", missing_prompts.join(", ")),
            Some(("prompts", "Write defaults")),
        )
    };

    let (bridge_ok, listener_ok, keychain_ok) = if env.probe_system {
        (
            existing.is_some() && probe_bridge_health(&cfg.listen_host, cfg.listen_port),
            existing.is_some() && probe_launchd_running(LISTENER_LABEL),
            probe_keychain_secret(&cfg.webhook_secret_keychain_service),
        )
    } else {
        (
            env.bridge_dir.join("bridge.py").is_file(),
            env.bridge_dir.join("run-listener.sh").is_file(),
            false,
        )
    };
    let ready_to_install = ws_ok && (!cfg.slack.enabled || (!project.is_empty() && slack_ok));
    let row_bridge = if bridge_ok && (!cfg.slack.enabled || listener_ok) {
        row_json(
            "bridge",
            "ok",
            format!(
                "Bridge listening on http://{}:{} · listener {}",
                cfg.listen_host,
                cfg.listen_port,
                if listener_ok { "running" } else { "idle" }
            ),
            Some(("bridge_install", "Restart / manage")),
        )
    } else if !ready_to_install {
        row_json(
            "bridge",
            "waiting",
            "Finish workspace and Slack/Composio project steps first",
            Some(("bridge_install", "Install & start")),
        )
    } else {
        let mut issues = Vec::new();
        if !keychain_ok {
            issues.push("signing secret");
        }
        if !bridge_ok {
            issues.push("bridge stopped");
        }
        if cfg.slack.enabled && !listener_ok {
            issues.push("listener stopped");
        }
        row_json(
            "bridge",
            "needs_action",
            format!("Not running ({})", issues.join(", ")),
            Some(("bridge_install", "Install & start")),
        )
    };

    json!({
        "rows": [
            row_composio_cli,
            row_composio_project,
            row_workspace,
            row_slack,
            row_github,
            row_linear,
            row_prompts,
            row_bridge,
        ],
        "prefill": {
            "composio_bin": composio_bin,
            "composio_project": project,
            "project_cwd": cfg.swarm.project_cwd,
            "repo": cfg.github.repo,
            "base_branch": cfg.github.base_branch,
            "slack_role": cfg.swarm.roles.slack_mention,
            "linear_role": cfg.swarm.roles.linear,
            "github_role": cfg.swarm.roles.github_pr,
            "slack_enabled": cfg.slack.enabled,
            "slack_team_id": cfg.slack.team_id,
            "slack_workspace_url": cfg.slack.workspace_url,
            "slack_user_id": cfg.slack.user_id,
            "slack_mention_names": cfg.slack.mention_names.join(", "),
            "slack_draft_dm_channel_id": cfg.slack.draft_dm_channel_id,
            "slack_ignore_own_messages": cfg.slack.ignore_own_messages,
            "github_enabled": cfg.github.enabled,
            "github_username": if cfg.github.username.is_empty() { gh_login.unwrap_or_default() } else { cfg.github.username },
            "github_trigger_on_review_requested": cfg.github.trigger_on_review_requested,
            "github_trigger_on_assigned": cfg.github.trigger_on_assigned,
            "linear_enabled": cfg.linear.enabled,
            "linear_team_id": cfg.linear.team_id,
            "linear_label_id": cfg.linear.label_id,
            "linear_label_name": cfg.linear.label_name,
            "prompts_dir": prompts_dir.to_string_lossy(),
            "configured": existing.is_some(),
        }
    })
}
