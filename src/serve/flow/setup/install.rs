//! Embedded bridge/prompt installer, Keychain webhook secret, and macOS LaunchAgent manager.

use super::StepError;
use super::config::{DEFAULT_HOST, FlowConfig};
use super::probe::{probe_keychain_secret, run_with_timeout};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::time::Duration;

pub(super) const BRIDGE_LABEL: &str = "io.github.priyanshuupadhyay.swarm.flow-composio-bridge";
pub(in crate::serve::flow) const LISTENER_LABEL: &str =
    "io.github.priyanshuupadhyay.swarm.flow-composio-listener";

pub(super) const PROMPT_FILES: [(&str, &str); 3] = [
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

const BRIDGE_FILES: [(&str, &str, u32); 5] = [
    ("bridge.py", include_str!("../assets/bridge.py"), 0o700),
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
         secret=$(/usr/bin/security find-generic-password -s '{service}' -w)\n\
         exec '{bin}' dev triggers listen \\\n\
           --project-name '{project}' \\\n\
           --toolkits slack \\\n\
           --trigger-slug SLACK_CHANNEL_MESSAGE_RECEIVED \\\n\
           --forward 'http://{host}:{port}/hook' \\\n\
           --webhook-secret \"$secret\"\n"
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
    let stdin = format!("add-generic-password -a flow -s {service} -w {secret}\n");
    let (code, _, err) = run_with_timeout(
        "/usr/bin/security",
        &["-i"],
        Some(stdin.as_bytes()),
        Duration::from_secs(5),
    )
    .map_err(StepError::Failed)?;
    if code != 0 {
        return Err(StepError::Failed(format!(
            "Could not store webhook secret in Keychain: {}",
            err.trim()
        )));
    }
    Ok(())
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

    let run_plutil = |args: &[&str]| -> Result<(), StepError> {
        let (code, _, err) =
            run_with_timeout("/usr/bin/plutil", args, None, Duration::from_secs(5))
                .map_err(StepError::Failed)?;
        if code != 0 {
            return Err(StepError::Failed(format!("plutil failed: {}", err.trim())));
        }
        Ok(())
    };

    run_plutil(&["-create", "xml1", "--", &tmp_s])?;
    run_plutil(&["-insert", "Label", "-string", label, "--", &tmp_s])?;
    run_plutil(&[
        "-insert",
        "ProgramArguments",
        "-xml",
        "<array/>",
        "--",
        &tmp_s,
    ])?;
    for (idx, arg) in program_args.iter().enumerate() {
        let key = format!("ProgramArguments.{idx}");
        run_plutil(&["-insert", &key, "-string", arg, "--", &tmp_s])?;
    }
    run_plutil(&["-insert", "RunAtLoad", "-bool", "YES", "--", &tmp_s])?;
    run_plutil(&["-insert", "KeepAlive", "-bool", "YES", "--", &tmp_s])?;
    run_plutil(&[
        "-insert",
        "ThrottleInterval",
        "-integer",
        "15",
        "--",
        &tmp_s,
    ])?;
    run_plutil(&[
        "-insert",
        "StandardOutPath",
        "-string",
        &log_s,
        "--",
        &tmp_s,
    ])?;
    run_plutil(&[
        "-insert",
        "StandardErrorPath",
        "-string",
        &log_s,
        "--",
        &tmp_s,
    ])?;
    run_plutil(&["-lint", "--", &tmp_s])?;
    std::fs::rename(&tmp, &plist)
        .map_err(|e| StepError::Failed(format!("Could not write plist {label}: {e}")))?;

    let uid = unsafe { libc::geteuid() };
    let domain = format!("gui/{uid}");
    let target = format!("{domain}/{label}");
    let _ = run_with_timeout(
        "/bin/launchctl",
        &["bootout", &target],
        None,
        Duration::from_secs(5),
    );
    std::thread::sleep(Duration::from_millis(600));
    let plist_s = plist.to_string_lossy().into_owned();
    let (code, _, err) = run_with_timeout(
        "/bin/launchctl",
        &["bootstrap", &domain, &plist_s],
        None,
        Duration::from_secs(10),
    )
    .map_err(StepError::Failed)?;
    if code != 0 {
        return Err(StepError::Failed(format!(
            "launchctl bootstrap {label} failed: {}",
            err.trim()
        )));
    }
    Ok(())
}

pub(super) fn uninstall_launch_agent(agents_dir: &Path, label: &str) {
    let uid = unsafe { libc::geteuid() };
    let target = format!("gui/{uid}/{label}");
    let _ = run_with_timeout(
        "/bin/launchctl",
        &["bootout", &target],
        None,
        Duration::from_secs(5),
    );
    let _ = std::fs::remove_file(agents_dir.join(format!("{label}.plist")));
}
