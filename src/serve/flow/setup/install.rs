//! Embedded bridge/prompt installer, Keychain webhook secret, and macOS LaunchAgent manager.

use super::StepError;
use super::config::{DEFAULT_HOST, FlowConfig};
use super::probe::{probe_keychain_secret, run_cmd};
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::Duration;

pub(super) const BRIDGE_LABEL: &str = "io.github.priyanshuupadhyay.swarm.flow-composio-bridge";
pub(in crate::serve::flow) const LISTENER_LABEL: &str =
    "io.github.priyanshuupadhyay.swarm.flow-composio-listener";

/// Legacy Paperclip Flow LaunchAgent labels removed when installing or uninstalling Swarm Flow.
const LEGACY_LABELS: [&str; 3] = [
    "io.github.priyanshuupadhyay.swarm.flow-receiver",
    "io.github.priyanshuupadhyay.swarm.flow-watchdog",
    "io.github.priyanshuupadhyay.swarm.flow-proxy",
];

pub(super) const PROMPT_FILES: [(&str, &str); 4] = [
    ("lead.md", include_str!("../assets/prompts/lead.md")),
    (
        "slack-mention.md",
        include_str!("../assets/prompts/slack-mention.md"),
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

const BRIDGE_FILES: [(&str, &str, u32); 9] = [
    ("bridge.py", include_str!("../assets/bridge.py"), 0o700),
    ("flow_ctl.py", include_str!("../assets/flow_ctl.py"), 0o700),
    ("schema.sql", include_str!("../assets/schema.sql"), 0o600),
    (
        "flow_store.py",
        include_str!("../assets/flow_store.py"),
        0o600,
    ),
    (
        "flow_clients.py",
        include_str!("../assets/flow_clients.py"),
        0o600,
    ),
    (
        "flow_lead.py",
        include_str!("../assets/flow_lead.py"),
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
        "flow_delivery.py",
        include_str!("../assets/flow_delivery.py"),
        0o600,
    ),
];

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
    Ok(())
}

pub(super) fn bridge_assets_current(dir: &Path) -> bool {
    BRIDGE_FILES.iter().all(|(name, expected, _)| {
        std::fs::read_to_string(dir.join(name))
            .map(|actual| actual == *expected)
            .unwrap_or(false)
    })
}

pub(super) fn render_listener_script(cfg: &FlowConfig, project: &str) -> String {
    let bin = if cfg.composio_bin.trim().is_empty() {
        "composio"
    } else {
        cfg.composio_bin.trim()
    };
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

pub(super) fn ensure_keychain_secret(service: &str) -> Result<(), StepError> {
    if probe_keychain_secret(service) {
        return Ok(());
    }

    let secret = format!(
        "{}{}",
        uuid::Uuid::new_v4().simple(),
        uuid::Uuid::new_v4().simple()
    );
    let stdin_line = format!("add-generic-password -a flow -s {service} -w {secret}\n");

    let mut child = Command::new("/usr/bin/security")
        .arg("-i")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| StepError::Failed(format!("Could not launch security CLI: {e}")))?;

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(stdin_line.as_bytes());
    }

    let output = child
        .wait_with_output()
        .map_err(|e| StepError::Failed(format!("Could not save Keychain secret: {e}")))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(StepError::Failed(format!(
            "Could not store webhook secret in Keychain: {}",
            err.trim()
        )));
    }
    Ok(())
}

fn run_plutil(args: &[&str]) -> Result<(), StepError> {
    let (code, _, err) =
        run_cmd("/usr/bin/plutil", args, Duration::from_secs(5)).map_err(StepError::Failed)?;
    if code != 0 {
        return Err(StepError::Failed(format!("plutil failed: {}", err.trim())));
    }
    Ok(())
}

fn build_plist_file(
    tmp_s: &str,
    label: &str,
    program_args: &[String],
    log_s: &str,
) -> Result<(), StepError> {
    run_plutil(&["-create", "xml1", "--", tmp_s])?;
    run_plutil(&["-insert", "Label", "-string", label, "--", tmp_s])?;
    run_plutil(&[
        "-insert",
        "ProgramArguments",
        "-xml",
        "<array/>",
        "--",
        tmp_s,
    ])?;

    for (idx, arg) in program_args.iter().enumerate() {
        let key = format!("ProgramArguments.{idx}");
        run_plutil(&["-insert", &key, "-string", arg, "--", tmp_s])?;
    }

    run_plutil(&["-insert", "RunAtLoad", "-bool", "YES", "--", tmp_s])?;
    run_plutil(&["-insert", "KeepAlive", "-bool", "YES", "--", tmp_s])?;
    run_plutil(&["-insert", "ThrottleInterval", "-integer", "15", "--", tmp_s])?;

    run_plutil(&["-insert", "StandardOutPath", "-string", log_s, "--", tmp_s])?;
    run_plutil(&[
        "-insert",
        "StandardErrorPath",
        "-string",
        log_s,
        "--",
        tmp_s,
    ])?;
    run_plutil(&["-lint", "--", tmp_s])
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
    let tmp = agents_dir.join(format!(".{label}.{}.tmp", uuid::Uuid::new_v4()));
    let tmp_s = tmp.to_string_lossy().into_owned();
    let log_s = logs_dir
        .join(format!("{log_name}.log"))
        .to_string_lossy()
        .into_owned();

    if let Err(err) = build_plist_file(&tmp_s, label, program_args, &log_s) {
        let _ = std::fs::remove_file(&tmp);
        return Err(err);
    }

    if let Err(err) = std::fs::rename(&tmp, &plist) {
        let _ = std::fs::remove_file(&tmp);
        return Err(StepError::Failed(format!(
            "Could not write plist {label}: {err}"
        )));
    }

    swarm::hud::bootstrap_plist(label, &plist).map_err(StepError::Failed)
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
