//! ACP launch configuration and post-spawn chair registration for AGY on the PTY host (ADR 0184).

use super::super::{agy_chair_log, store_log, swarm_bin};
use crate::cli::pty_host::{AcpSpawnConfig, host_supports_acp};
use std::env;
use std::path::{Path, PathBuf};
use swarm::providers::Provider;

pub(super) struct AcpLaunchFiles {
    pub(super) config_arg: String,
    config_path: PathBuf,
    session_path: PathBuf,
}

impl AcpLaunchFiles {
    pub(super) fn cleanup(&self) {
        let _ = std::fs::remove_file(&self.config_path);
        let _ = std::fs::remove_file(&self.session_path);
    }

    pub(super) fn finish(
        &self,
        connection: &rusqlite::Connection,
        session_id: &str,
        agent_id: &str,
        pane: &str,
    ) {
        let _ = std::fs::remove_file(&self.config_path);

        if let Ok(agy_id) = std::fs::read_to_string(&self.session_path) {
            let agy_id = agy_id.trim();
            if !agy_id.is_empty() {
                if agent_id == "orchestrator" {
                    let _ = swarm::store::set_chair(connection, session_id, Some(("agy", agy_id)));
                }
                if let Some(log) = agy_chair_log(agy_id) {
                    let _ = store_log(connection, session_id, agent_id, pane, &log);
                }
            }
        }

        let _ = std::fs::remove_file(&self.session_path);
    }
}

pub(super) fn should_use_acp(
    provider: Provider,
    adapter: &swarm::adapter::Adapter,
    active_pty_host: Option<&str>,
    command: &[String],
) -> bool {
    provider == Provider::Agy
        && adapter.spawn.contains("pty spawn")
        && active_pty_host.is_some_and(|socket| host_supports_acp(Path::new(socket)))
        && !command.is_empty()
}

pub(super) fn prepare_acp_launch(
    command: &[String],
    root: &Path,
    home: &str,
    adapter: &str,
    session_id: &str,
    agent_id: &str,
    active_pty_host: Option<&str>,
) -> Result<AcpLaunchFiles, Box<dyn std::error::Error>> {
    let exe = std::fs::canonicalize(env::current_exe()?)?;
    let bin = swarm_bin(root, session_id, &exe)?;
    let runs = root.join("runs").join(session_id);
    std::fs::create_dir_all(&runs)?;
    let config_path = runs.join(format!("{agent_id}.acp.json"));
    let session_path = runs.join(format!("{agent_id}.acp-session"));
    let log_path = runs.join(format!("acp-{agent_id}.log"));
    let live_path = swarm::bus::pi_live_file(root, session_id, agent_id);
    let config = build_acp_config(
        command,
        &env::current_dir()?,
        &bin,
        home,
        adapter,
        session_id,
        agent_id,
        root,
        (agent_id == "orchestrator")
            .then_some(active_pty_host)
            .flatten(),
        &live_path,
        &log_path,
        &session_path,
    );
    std::fs::write(&config_path, serde_json::to_string(&config)?)?;
    Ok(AcpLaunchFiles {
        config_arg: config_path.to_string_lossy().into_owned(),
        config_path,
        session_path,
    })
}

#[expect(
    clippy::too_many_arguments,
    reason = "Maps resolved launch arguments and paths into one AcpSpawnConfig."
)]
fn build_acp_config(
    command: &[String],
    cwd: &Path,
    bin: &Path,
    home: &str,
    adapter: &str,
    session_id: &str,
    agent_id: &str,
    root: &Path,
    pty_host: Option<&str>,
    live_path: &Path,
    log_path: &Path,
    session_path: &Path,
) -> AcpSpawnConfig {
    let executable = command.first().cloned().unwrap_or_else(|| "agy".to_owned());
    let mut args = vec!["acp".to_owned()];
    let mut model = None;
    let mut effort = None;
    let mut mode = None;
    let mut resume_id = None;
    let mut initial_prompt: Option<String> = None;
    let mut iter = command.iter().skip(1).peekable();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--model" => model = iter.next().cloned(),
            "--effort" => effort = iter.next().cloned(),
            "--mode" => mode = iter.next().cloned(),
            "--conversation" | "--resume" | "-r" => resume_id = iter.next().cloned(),
            "--dangerously-skip-permissions" | "--sandbox" => args.push(arg.clone()),
            "--add-dir" | "--agent" | "--log-file" => {
                if let Some(val) = iter.next() {
                    args.push(arg.clone());
                    args.push(val.clone());
                }
            }
            "-i" | "--prompt-interactive" => {
                if let Some(prompt) = iter.next() {
                    initial_prompt = Some(prompt.clone());
                }
            }
            "--" => {
                let rest: Vec<&str> = iter.map(String::as_str).collect();
                if !rest.is_empty() {
                    initial_prompt = Some(rest.join(" "));
                }
                break;
            }
            other if !other.starts_with('-') => {
                initial_prompt = Some(match initial_prompt {
                    Some(prev) => format!("{prev} {other}"),
                    None => other.to_owned(),
                });
            }
            _ => {}
        }
    }

    let mut child_env = std::collections::HashMap::new();
    let base_path = env::var("PATH").unwrap_or_else(|_| "/usr/local/bin:/usr/bin:/bin".into());
    child_env.insert(
        "PATH".into(),
        format!("{}:{base_path}", bin.to_string_lossy()),
    );
    child_env.insert("SWARM_SESSION_ID".into(), session_id.to_owned());
    child_env.insert("SWARM_AGENT_ID".into(), agent_id.to_owned());
    child_env.insert("SWARM_HOME".into(), home.to_owned());
    child_env.insert("SWARM_ADAPTER".into(), adapter.to_owned());
    if let Some(host) = pty_host {
        child_env.insert("SWARM_PTY_HOST".into(), host.to_owned());
    }

    AcpSpawnConfig {
        cwd: cwd.to_string_lossy().into_owned(),
        env: child_env,
        executable,
        args,
        model,
        effort,
        mode,
        resume_id,
        initial_prompt,
        live_file: live_path.to_string_lossy().into_owned(),
        log_file: log_path.to_string_lossy().into_owned(),
        session_file: session_path.to_string_lossy().into_owned(),
        root: root.to_string_lossy().into_owned(),
        session: session_id.to_owned(),
        agent: agent_id.to_owned(),
        swarm_bin: Some(bin.join("swarm").to_string_lossy().into_owned()),
    }
}
