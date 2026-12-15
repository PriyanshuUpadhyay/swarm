//! Embedded bridge/prompt installer, Keychain webhook secret, and macOS LaunchAgent manager.

use super::StepError;
use super::config::{DEFAULT_HOST, FlowConfig};
use rusqlite::{Connection, OpenFlags};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

pub(super) const BRIDGE_LABEL: &str = "io.github.priyanshuupadhyay.swarm.flow-composio-bridge";
pub(in crate::serve::flow) const LISTENER_LABEL: &str =
    "io.github.priyanshuupadhyay.swarm.flow-composio-listener";
const LAUNCHD_THROTTLE_SECS: u64 = 30;

/// Legacy Paperclip Flow LaunchAgent labels removed when installing or uninstalling Swarm Flow.
const LEGACY_LABELS: [&str; 3] = [
    "io.github.priyanshuupadhyay.swarm.flow-receiver",
    "io.github.priyanshuupadhyay.swarm.flow-watchdog",
    "io.github.priyanshuupadhyay.swarm.flow-proxy",
];

pub(super) const PROMPT_FILES: [(&str, &str); 4] = [
    (
        "slack-mention.md",
        include_str!("../assets/prompts/slack-mention.md"),
    ),
    (
        "slack-monitor.md",
        include_str!("../assets/prompts/slack-monitor.md"),
    ),
    (
        "linear-task.md",
        include_str!("../assets/prompts/linear-task.md"),
    ),
    (
        "pr-review.md",
        include_str!("../assets/prompts/pr-review.md"),
    ),
];

pub(in crate::serve::flow) const BRIDGE_FILES: [(&str, &str, u32); 15] = [
    ("bridge.py", include_str!("../assets/bridge.py"), 0o700),
    (
        "flow_chats.py",
        include_str!("../assets/flow_chats.py"),
        0o600,
    ),
    ("schema.sql", include_str!("../assets/schema.sql"), 0o600),
    (
        "rule_defaults.json",
        include_str!("../assets/rule_defaults.json"),
        0o600,
    ),
    (
        "flow_store.py",
        include_str!("../assets/flow_store.py"),
        0o600,
    ),
    (
        "flow_queue.py",
        include_str!("../assets/flow_queue.py"),
        0o600,
    ),
    (
        "flow_clients.py",
        include_str!("../assets/flow_clients.py"),
        0o600,
    ),
    (
        "flow_slack.py",
        include_str!("../assets/flow_slack.py"),
        0o600,
    ),
    (
        "flow_links.py",
        include_str!("../assets/flow_links.py"),
        0o600,
    ),
    (
        "flow_rules.py",
        include_str!("../assets/flow_rules.py"),
        0o600,
    ),
    (
        "flow_github.py",
        include_str!("../assets/flow_github.py"),
        0o600,
    ),
    (
        "flow_intake.py",
        include_str!("../assets/flow_intake.py"),
        0o600,
    ),
    (
        "flow_monitor.py",
        include_str!("../assets/flow_monitor.py"),
        0o600,
    ),
    (
        "flow_monitor_posts.py",
        include_str!("../assets/flow_monitor_posts.py"),
        0o600,
    ),
    (
        "flow_delivery.py",
        include_str!("../assets/flow_delivery.py"),
        0o600,
    ),
];

const OBSOLETE_BRIDGE_FILES: [&str; 2] = ["flow_lead.py", "flow_ctl.py"];

pub(super) fn launch_agents_dir(home: &Path) -> PathBuf {
    home.join("Library/LaunchAgents")
}

pub(super) fn logs_dir(home: &Path) -> PathBuf {
    home.join("Library/Logs/swarm-flow")
}

pub(super) fn write_prompts(dir: &Path, overwrite: bool) -> Result<usize, StepError> {
    std::fs::create_dir_all(dir)
        .map_err(|e| StepError::Failed(format!("Could not create prompts folder: {e}")))?;

    let mut written = 0;
    for (name, content) in PROMPT_FILES {
        let path = dir.join(name);
        if overwrite || !path.exists() {
            std::fs::write(&path, content)
                .map_err(|e| StepError::Failed(format!("Could not write {name}: {e}")))?;
            written += 1;
        }
    }
    Ok(written)
}

fn legacy_queue_busy(path: &Path) -> rusqlite::Result<bool> {
    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let db = conn.transaction()?;
    if !db.table_exists(None, "lead_queue")? {
        return Ok(false);
    }
    let pending: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM lead_queue WHERE status IN ('pending', 'starting'))",
        [],
        |row| row.get(0),
    )?;
    Ok(pending || !super::super::legacy::unresolved(&db, 1)?.is_empty())
}

fn require_drained(dir: &Path) -> Result<(), StepError> {
    let path = dir.join("state.sqlite");
    let exists = path
        .try_exists()
        .map_err(|e| StepError::Failed(e.to_string()))?;

    if exists
        && legacy_queue_busy(&path).map_err(|e| {
            StepError::Failed(format!("Could not check the previous Flow queue: {e}"))
        })?
    {
        return Err(StepError::BadRequest(
            "Finish queued work in the previous bridge. Run flow_ctl.py pending-events and check each delivery in Swarm. For completed work, record a later skip for that item before upgrading. A skip clears earlier deliveries for the same item.".into(),
        ));
    }
    Ok(())
}

pub(super) fn prepare_upgrade(env: &super::FlowEnv) -> Result<(), StepError> {
    require_drained(&env.bridge_dir)?;
    let plist = launch_agents_dir(&env.home).join(format!("{BRIDGE_LABEL}.plist"));
    if !env.probe_system || !plist.exists() || !env.bridge_dir.join("flow_lead.py").exists() {
        return Ok(());
    }

    // Close the intake race between the first check and replacing the old scripts.
    if !swarm::hud::bootout_wait(BRIDGE_LABEL) {
        return Err(StepError::Failed(
            "Could not stop the previous Flow bridge.".into(),
        ));
    }
    if let Err(err) = require_drained(&env.bridge_dir) {
        swarm::hud::bootstrap_plist(BRIDGE_LABEL, &plist).map_err(StepError::Failed)?;
        return Err(err);
    }
    Ok(())
}

pub(super) fn write_bridge_files(dir: &Path) -> Result<(), StepError> {
    std::fs::create_dir_all(dir)
        .map_err(|e| StepError::Failed(format!("Could not create Flow dir: {e}")))?;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));

    for (name, content, mode) in BRIDGE_FILES {
        let path = dir.join(name);
        std::fs::write(&path, content)
            .map_err(|e| StepError::Failed(format!("Could not write {name}: {e}")))?;
        let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(mode));
    }

    for name in OBSOLETE_BRIDGE_FILES {
        if let Err(err) = std::fs::remove_file(dir.join(name))
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(StepError::Failed(format!("Could not remove {name}: {err}")));
        }
    }
    Ok(())
}

pub(super) fn bridge_assets_current(dir: &Path) -> bool {
    if OBSOLETE_BRIDGE_FILES
        .iter()
        .any(|name| dir.join(name).exists())
    {
        return false;
    }
    BRIDGE_FILES.iter().all(|(name, expected, _)| {
        std::fs::read_to_string(dir.join(name))
            .map(|actual| actual == *expected)
            .unwrap_or(false)
    })
}

pub(super) fn render_listener_script(cfg: &FlowConfig, project: &str) -> String {
    let bin = cfg.composio_bin.trim();
    let port = cfg.listen_port;
    let host = if cfg.listen_host.trim().is_empty() {
        DEFAULT_HOST
    } else {
        cfg.listen_host.trim()
    };
    let service = &cfg.webhook_secret_keychain_service;

    format!(
        "#!/bin/sh\n\
         # Managed by Swarm Flow Setup. Streams Slack channel mentions to the local bridge.\n\
         set -eu\n\
         export PATH=\"/opt/homebrew/bin:/usr/local/bin:$HOME/.local/bin:/usr/bin:/bin\"\n\
         COMPOSIO_WEBHOOK_SECRET=$(/usr/bin/security find-generic-password -s '{service}' -w)\n\
         export COMPOSIO_WEBHOOK_SECRET\n\
         exec '{bin}' dev triggers listen \\\n\
           --project-name '{project}' \\\n\
           --toolkits slack \\\n\
           --trigger-slug SLACK_CHANNEL_MESSAGE_RECEIVED \\\n\
           --forward 'http://{host}:{port}/hook'\n"
    )
}

pub(super) fn write_listener_script(
    bridge_dir: &Path,
    cfg: &FlowConfig,
    project: &str,
) -> Result<PathBuf, StepError> {
    let listener_sh = bridge_dir.join("run-listener.sh");
    let script = render_listener_script(cfg, project);
    std::fs::write(&listener_sh, script)
        .map_err(|e| StepError::Failed(format!("Could not write run-listener.sh: {e}")))?;
    let _ = std::fs::set_permissions(&listener_sh, std::fs::Permissions::from_mode(0o700));
    Ok(listener_sh)
}

pub(super) fn ensure_keychain_secret(service: &str) -> Result<(), StepError> {
    if swarm::keys::saved_service(service) {
        return Ok(());
    }

    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    swarm::keys::save_service(service, "flow", &secret).map_err(StepError::Failed)
}

pub(super) fn install_launch_agent(
    agents_dir: &Path,
    logs_dir: &Path,
    label: &str,
    program_args: &[String],
    log_name: &str,
) -> Result<(), StepError> {
    std::fs::create_dir_all(agents_dir)
        .map_err(|e| StepError::Failed(format!("Could not create LaunchAgents dir: {e}")))?;
    std::fs::create_dir_all(logs_dir)
        .map_err(|e| StepError::Failed(format!("Could not create logs dir: {e}")))?;

    let plist = agents_dir.join(format!("{label}.plist"));
    let log_path = logs_dir.join(format!("{log_name}.log"));
    let xml = swarm::hud::launch_agent_plist(label, program_args, &log_path, LAUNCHD_THROTTLE_SECS);
    swarm::paths::write_atomic(&plist, &xml)
        .map_err(|e| StepError::Failed(format!("Could not write plist {label}: {e}")))?;

    swarm::hud::bootstrap_plist(label, &plist).map_err(StepError::Failed)
}

pub(super) fn install_listener_agent(home: &Path, listener_sh: &Path) -> Result<(), StepError> {
    install_launch_agent(
        &launch_agents_dir(home),
        &logs_dir(home),
        LISTENER_LABEL,
        &["/bin/sh".into(), listener_sh.to_string_lossy().into_owned()],
        "flow-composio-listener",
    )
}

pub(super) fn uninstall_launch_agent(agents_dir: &Path, label: &str) -> bool {
    let unloaded = swarm::hud::bootout_wait(label);
    let _ = std::fs::remove_file(agents_dir.join(format!("{label}.plist")));
    unloaded
}

pub(super) fn uninstall_legacy_agents(agents_dir: &Path) {
    for label in LEGACY_LABELS {
        let _ = swarm::hud::bootout_wait(label);
        let _ = std::fs::remove_file(agents_dir.join(format!("{label}.plist")));
    }
}
