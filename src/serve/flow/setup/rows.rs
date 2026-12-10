//! Setup row projection and prefill payload for `GET /api/flow/setup`.

use super::FlowEnv;
use super::config::{
    FlowConfig, detect_composio_bin, detect_gh_bin, effective_composio_project, load_config,
};
use super::install::{LISTENER_LABEL, PROMPT_FILES, bridge_assets_current};
use super::probe::{
    ComposioCliState, probe_bridge_health, probe_composio_cli, probe_gh_user,
    probe_keychain_secret, probe_launchd_running,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

fn row_json(id: &str, state: &str, detail: impl Into<String>, action: (&str, &str)) -> Value {
    let (step, label) = action;
    json!({
        "id": id,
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
    match state {
        ComposioCliState::Ready(detail) => {
            row_json("composio_cli", "ok", detail, ("composio_cli", "Guide"))
        }
        ComposioCliState::Unauthenticated(detail) => row_json(
            "composio_cli",
            "needs_action",
            detail,
            ("composio_cli", "Sign in"),
        ),
        ComposioCliState::Missing => row_json(
            "composio_cli",
            "needs_action",
            "Install the Composio CLI and sign in (no Slack app or public server needed)",
            ("composio_cli", "Install guide"),
        ),
    }
}

fn composio_project_row(project: &str) -> Value {
    if !project.is_empty() {
        return row_json(
            "composio_project",
            "ok",
            format!("Project {project} · trigger SLACK_CHANNEL_MESSAGE_RECEIVED"),
            ("composio_project", "Edit"),
        );
    }

    row_json(
        "composio_project",
        "needs_action",
        "Link a Composio developer project and create the Slack channel mention trigger",
        ("composio_project", "Set up"),
    )
}

fn workspace_row(cfg: &FlowConfig, config_err: Option<&str>) -> (bool, Value) {
    if let Some(err) = config_err {
        return (
            false,
            row_json("workspace", "needs_action", err, ("workspace", "Inspect")),
        );
    }

    let ws_ok = !cfg.swarm.project_cwd.trim().is_empty()
        && Path::new(&cfg.swarm.project_cwd).is_dir()
        && !cfg.github.repo.trim().is_empty();

    if ws_ok {
        let detail = format!(
            "{} · {} ({}) · roles {}/{}/{}",
            cfg.github.repo,
            cfg.swarm.project_cwd,
            cfg.github.base_branch,
            cfg.swarm.roles.slack_mention,
            cfg.swarm.roles.linear,
            cfg.swarm.roles.github_pr
        );
        return (
            true,
            row_json("workspace", "ok", detail, ("workspace", "Edit")),
        );
    }

    (
        false,
        row_json(
            "workspace",
            "needs_action",
            "Choose the Swarm checkout, GitHub owner/repo, base branch, and Chair roles",
            ("workspace", "Configure"),
        ),
    )
}

fn slack_row(cfg: &FlowConfig) -> (bool, Value) {
    if !cfg.slack.enabled {
        return (true, row_json("slack", "ok", "Disabled", ("slack", "Edit")));
    }

    let ok = !cfg.slack.team_id.is_empty()
        && !cfg.slack.user_id.is_empty()
        && !cfg.slack.draft_dm_channel_id.is_empty();

    if ok {
        let detail = format!(
            "Team {} · user {} · drafts to DM {}",
            cfg.slack.team_id, cfg.slack.user_id, cfg.slack.draft_dm_channel_id
        );
        return (true, row_json("slack", "ok", detail, ("slack", "Edit")));
    }

    (
        false,
        row_json(
            "slack",
            "needs_action",
            "Set your Slack team ID, user ID, mention keywords, and private self-DM channel",
            ("slack", "Configure"),
        ),
    )
}

fn github_row(cfg: &FlowConfig, gh_login: Option<&str>) -> Value {
    if !cfg.github.enabled {
        return row_json("github", "ok", "Disabled", ("github", "Edit"));
    }

    let user = if !cfg.github.username.is_empty() {
        Some(cfg.github.username.as_str())
    } else {
        gh_login
    };

    let Some(user) = user else {
        return row_json(
            "github",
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
        "ok",
        format!(
            "gh @{user} · {trigger_text} (every {} s)",
            cfg.github_poll_interval_secs
        ),
        ("github", "Edit"),
    )
}

fn linear_row(cfg: &FlowConfig) -> Value {
    let poll = cfg.linear_poll_interval_secs;
    if !cfg.linear.enabled {
        return row_json(
            "linear",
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
        "needs_action",
        "Enabled, but team ID or trigger label ID is missing",
        ("linear", "Configure"),
    )
}

fn prompts_row(prompts_dir: &Path) -> Value {
    let missing: Vec<&str> = PROMPT_FILES
        .iter()
        .filter(|(name, _)| !prompts_dir.join(name).is_file())
        .map(|(name, _)| *name)
        .collect();

    if missing.is_empty() {
        return row_json(
            "prompts",
            "ok",
            format!(
                "Editable Chair -> Coder -> Checker -> Reviewer prompts in {}",
                prompts_dir.display()
            ),
            ("prompts", "Manage"),
        );
    }

    row_json(
        "prompts",
        "needs_action",
        format!("Missing prompt files: {}", missing.join(", ")),
        ("prompts", "Write defaults"),
    )
}

fn bridge_row(
    env: &FlowEnv,
    cfg: &FlowConfig,
    probes: &LiveProbes,
    ready_to_install: bool,
) -> Value {
    let current = bridge_assets_current(&env.bridge_dir);
    if probes.bridge_ok && (!cfg.slack.enabled || probes.listener_ok) && current {
        let listener_state = if probes.listener_ok {
            "running"
        } else {
            "idle"
        };
        return row_json(
            "bridge",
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
        "needs_action",
        format!("Needs action ({})", issues.join(", ")),
        ("bridge_install", "Install & start"),
    )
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

    json!({
        "rows": [
            composio_cli_row(&probes.composio),
            composio_project_row(&project),
            row_workspace,
            row_slack,
            github_row(&cfg, probes.gh_login.as_deref()),
            linear_row(&cfg),
            prompts_row(&prompts_dir),
            bridge_row(env, &cfg, &probes, ready_to_install),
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
            "github_username": github_username,
            "github_trigger_on_review_requested": cfg.github.trigger_on_review_requested,
            "github_trigger_on_assigned": cfg.github.trigger_on_assigned,
            "github_poll_interval_secs": cfg.github_poll_interval_secs,
            "linear_enabled": cfg.linear.enabled,
            "linear_team_id": cfg.linear.team_id,
            "linear_label_id": cfg.linear.label_id,
            "linear_label_name": cfg.linear.label_name,
            "linear_poll_interval_secs": cfg.linear_poll_interval_secs,
            "prompts_dir": prompts_dir.to_string_lossy(),
        }
    })
}
