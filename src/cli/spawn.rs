//! CLI spawn.

use super::*;

mod replacement;
#[cfg(feature = "serve")]
pub(crate) use replacement::worker_message_seq;
pub(crate) use replacement::{FailedPane, FailedTurn, replacement_runner};
mod staged;
pub(crate) use staged::{pane_marker, pi_worker_id, record_staged_exit, worker_log_path};

pub(crate) fn profile_path(
    root: &std::path::Path,
    session: &str,
    agent: &str,
) -> std::path::PathBuf {
    root.join(format!("runs/{session}/{agent}.profile.json"))
}

pub(crate) const PI_SESSIONS_MARKER: &str = "pi-sessions";
pub(crate) const HANDOFF_HISTORY_BYTES: u64 = 16 * 1024 * 1024;
pub(crate) const WORKER_LOG_ABSENT: &str = "absent";

/// Bind failure details and transcript bytes without exposing either in argv.
pub(crate) fn failure_digest(bytes: impl AsRef<[u8]>) -> String {
    use sha2::Digest;
    format!("{:x}", sha2::Sha256::digest(bytes))
}

/// What `launch` resolved for one agent's pane.
pub(crate) struct SpawnOptions<'a> {
    pub(crate) provider: Provider,
    pub(crate) pi_dir: Option<&'a std::path::Path>,
    pub(crate) account: Option<&'a swarm::profiles::Account>,
    pub(crate) command: &'a [String],
    pub(crate) runner: &'a swarm::config::Runner,
    pub(crate) cli_default_model: bool,
    pub(crate) replacement: Option<&'a FailedPane<'a>>,
}

pub(crate) fn add_agent(
    connection: &rusqlite::Connection,
    root: &std::path::Path,
    adapter_name: &str,
    session_id: &str,
    agent_id: &str,
    role: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let pane = if role == "orchestrator" {
        Some(swarm::adapter::load(root, adapter_name)?.run("self", &[])?)
    } else {
        None
    };
    // Immediate: a read that upgrades to a write fails at once when another swarm wrote first;
    // taking the write lock before the read waits on busy_timeout instead.
    let transaction =
        rusqlite::Transaction::new_unchecked(connection, rusqlite::TransactionBehavior::Immediate)?;
    // A chair registers again each time its CLI starts, from a pane that may be new. Any other
    // clash is still an error, so a second agent cannot take an existing agent's name.
    let rejoins = pane.is_some()
        && swarm::store::agents(&transaction, session_id)?
            .iter()
            .any(|agent| agent.id == agent_id && agent.role == role);
    if !rejoins {
        swarm::store::add_agent(&transaction, session_id, agent_id, role)?;
    }
    // An orchestrator that cannot say which pane it is in is refused, because the alternative is
    // a chat that starts, looks healthy, and drops the first message somebody types into it.
    if let Some(pane) = pane {
        swarm::store::set_adapter(&transaction, session_id, adapter_name)?;
        swarm::store::set_pane(&transaction, session_id, agent_id, &pane)?;
    }
    transaction.commit()?;
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "A context struct is to replace these parameters."
)]
pub(crate) fn register_spawned_pane(
    connection: &rusqlite::Connection,
    adapter: &swarm::adapter::Adapter,
    session_id: &str,
    agent_id: &str,
    role: &str,
    provider: Option<Provider>,
    vars: &[(&str, &str)],
    launch: Option<swarm::store::LaunchMetadata<'_>>,
    line: impl FnOnce() -> Result<Option<String>, Box<dyn std::error::Error>>,
) -> Result<(String, Option<String>), Box<dyn std::error::Error>> {
    // A chair whose pane ended takes its row back, as `launch --resume` does (ADR 0107). Any other
    // id that the session holds is still refused by the insert.
    let ended = agent_id == "orchestrator"
        && swarm::store::agents(connection, session_id)?
            .iter()
            .any(|agent| agent.id == agent_id && agent.pane.is_none());
    if ended {
        connection.execute(
            "UPDATE agent SET role = ?3 WHERE session_id = ?1 AND id = ?2",
            (session_id, agent_id, role),
        )?;
    } else {
        swarm::store::add_agent(connection, session_id, agent_id, role)?;
    }
    if let Some(provider) = provider {
        swarm::store::set_provider(connection, session_id, agent_id, provider)?;
    }
    // The launch line is written only after the insert above refused no live id, so a duplicate
    // spawn leaves the live seat's script alone.
    let text = match line() {
        Ok(text) => text,
        Err(error) => {
            if !ended {
                swarm::store::remove_agent(connection, session_id, agent_id)?;
            }
            return Err(error);
        }
    };
    let pane = match adapter.run("spawn", vars) {
        Ok(pane) => pane,
        Err(error) => {
            if !ended {
                swarm::store::remove_agent(connection, session_id, agent_id)?;
            }
            return Err(error);
        }
    };
    swarm::store::set_pane(connection, session_id, agent_id, &pane)?;
    if let Some(launch) = launch {
        swarm::store::set_launch_metadata(connection, session_id, agent_id, role, launch)?;
    }
    Ok((pane, text))
}

pub(crate) fn list_models(
    provider: Provider,
) -> Result<swarm::providers::ModelList, Box<dyn std::error::Error>> {
    let models =
        provider.models(|cli, args| tool_stdout(cli, args).map_err(|error| error.to_string()))?;
    if models.is_empty() {
        return Err(format!("swarm: {provider} returned no models").into());
    }
    Ok(swarm::providers::ModelList { provider, models })
}

/// Where `launch` may pre-trust Codex and AGY for `cwd`; see `swarm::bus::trust_target`.
pub(crate) fn trust_target(
    cwd: &std::path::Path,
    user_home: &std::path::Path,
) -> Result<std::path::PathBuf, String> {
    let git_root = std::process::Command::new("git")
        .arg("-C")
        .arg(cwd)
        .args(["rev-parse", "--show-toplevel"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| {
            std::fs::canonicalize(String::from_utf8_lossy(&output.stdout).trim()).ok()
        });
    let uid = std::os::unix::fs::MetadataExt::uid(
        &std::fs::metadata(user_home).map_err(|error| error.to_string())?,
    );
    let swarm_home = swarm::paths::home().map_err(|error| error.to_string())?;
    let scratch_roots: Vec<_> = [
        std::path::PathBuf::from(format!("/private/tmp/claude-{uid}")),
        std::path::Path::new(&swarm_home).join(".swarm/ws"),
        user_home.join("swarm/workspaces.noindex"),
    ]
    .into_iter()
    .chain(user_temp_dir())
    .filter_map(|root| std::fs::canonicalize(root).ok())
    .collect();
    swarm::bus::trust_target(
        cwd,
        git_root.as_deref(),
        &std::fs::canonicalize(user_home).map_err(|error| error.to_string())?,
        &scratch_roots,
    )
}

/// The private temp folder macOS gives this account, where `$TMPDIR` and `mktemp -d` point. It is
/// read from the OS, not from `TMPDIR`, so a pane cannot widen the scratch root by setting it.
#[cfg(target_os = "macos")]
fn user_temp_dir() -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStrExt;
    let mut buf = [0 as libc::c_char; libc::PATH_MAX as usize];
    // SAFETY: confstr writes at most buf.len() bytes, NUL included, and returns the needed size.
    let len = unsafe { libc::confstr(libc::_CS_DARWIN_USER_TEMP_DIR, buf.as_mut_ptr(), buf.len()) };
    if len == 0 || len > buf.len() {
        return None;
    }
    // SAFETY: a nonzero len that fits means confstr wrote a NUL-terminated string.
    let path = unsafe { std::ffi::CStr::from_ptr(buf.as_ptr()) };
    Some(std::ffi::OsStr::from_bytes(path.to_bytes()).into())
}

#[cfg(not(target_os = "macos"))]
fn user_temp_dir() -> Option<std::path::PathBuf> {
    None
}

pub(crate) fn spawn_agent(
    connection: &rusqlite::Connection,
    root: &std::path::Path,
    agent_id: &str,
    role: &str,
    options: SpawnOptions<'_>,
    account_deadline: std::time::Instant,
) -> Result<String, Box<dyn std::error::Error>> {
    // Before any pane, file, or bus work: the id names a pane, a bus row, and a run script.
    if !swarm::bus::valid_agent_id(agent_id) {
        return Err(format!("swarm: bad agent id {agent_id}").into());
    }
    let account = options.account.cloned();
    let session_id = session_id()?;
    let provider = options.provider;

    // Check before any pane or agent row. A failed list read leaves launch to the CLI.
    if let (provider @ (Provider::Claude | Provider::Codex), Some(model)) =
        (provider, swarm::bus::command_model(options.command))
    {
        let account_env = account
            .as_ref()
            .map(|account| account.env.clone())
            .unwrap_or_default();

        let models = provider.models(|cli, args| {
            let mut command = std::process::Command::new(cli);
            command.args(args);
            for key in provider.account_env_keys() {
                command.env_remove(key);
            }
            let output = command
                .envs(&account_env)
                .output()
                .map_err(|error| error.to_string())?;
            checked_stdout(cli, output).map_err(|error| error.to_string())
        });

        if let Ok(models) = models
            && !models.is_empty()
            && !models.iter().any(|listed| listed.id == model)
            // A wrapper without the quoted alias is not a readable Claude catalog.
            && (provider != Provider::Claude
                || Provider::claude_catalog().is_some_and(|catalog| {
                    Provider::model_known(&catalog, "sonnet")
                        && !Provider::model_known(&catalog, model)
                }))
        {
            let current_account = account.as_ref().map(|account| account.name.as_str());

            let other_accounts = load_accounts(provider, account_deadline)
                .map(|list| {
                    list.accounts
                        .into_iter()
                        .filter(|account| Some(account.name.as_str()) != current_account)
                        .map(|account| account.name)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();

            let models = models.into_iter().map(|model| model.id).collect::<Vec<_>>();
            return Err(swarm::bus::model_refusal(
                provider,
                model,
                current_account,
                &other_accounts,
                &models,
            )
            .into());
        }
    }

    let mut adapter = swarm::adapter::load(root, &adapter_name())?;
    if let Some(failed) = options.replacement {
        adapter.deadline = Some(failed.deadline);
    }
    let session = session_id.to_string();
    let home = swarm::paths::home()?;
    let current_adapter = adapter_name();

    // ADR 0131: a chair of the app's adapter runs on a headless host of its own, so its chat
    // needs no tmux, unless the owner chose tmux.
    let pty_host =
        if current_adapter == "tmux-swarm" && agent_id == "orchestrator" && chat_on_pty(root) {
            Some(ensure_pty_host(&session)?.to_string_lossy().into_owned())
        } else {
            options.replacement.and_then(|failed| failed.host.clone())
        };
    let active_pty_host = pty_host
        .clone()
        .or_else(|| env::var("SWARM_PTY_HOST").ok().filter(|v| !v.is_empty()));

    let use_acp = acp::should_use_acp(
        provider,
        &adapter,
        active_pty_host.as_deref(),
        options.command,
    );
    let mut vars = vec![
        ("session_id", session.as_str()),
        ("agent_id", agent_id),
        ("home", home.as_str()),
        ("adapter", current_adapter.as_str()),
    ];
    if let Some(socket) = &pty_host {
        vars.push(("pty_host", socket));
    }

    // A detached tmux session needs a distinct name while its predecessor is still open.
    let suffix = options
        .replacement
        .map(|failed| format!("-{}", failed.launch_id));
    if let Some(suffix) = &suffix {
        vars.push(("replacement_suffix", suffix));
    }

    let acp_files = if use_acp {
        Some(acp::prepare_acp_launch(
            options.command,
            root,
            &home,
            &current_adapter,
            &session_id,
            agent_id,
            active_pty_host.as_deref(),
        )?)
    } else {
        None
    };

    if let Some(files) = &acp_files {
        vars.push(("acp_config", files.config_arg.as_str()));
    }

    let line = || -> CliResult<String> {
        // When run through the pane's `runs/<session>/bin/swarm` link, current_exe is that link,
        // and linking to it would make the link point at itself.
        let exe = std::fs::canonicalize(env::current_exe()?)?;
        // The agent's own `swarm inbox` and `swarm finish` must run this binary, not an older
        // `swarm` on the pane's PATH, which refuses a database another build made. The pane gets
        // a dir with only a link to it, since this binary's own dir (such as ~/.cargo/bin) holds
        // other tools that would shadow the owner's.
        let bin = swarm_bin(root, &session_id, &exe)?;
        let path = format!(
            "export PATH={}:\"$PATH\"; ",
            swarm::adapter::shell_line(&[bin.to_string_lossy().into_owned()])
        );

        let exe = exe.to_string_lossy().into_owned();
        let hook = swarm::adapter::shell_line(&[exe.clone(), "exited".into()]);
        // The launch command has the hook flags already.
        let command = options.command;
        let has_question_mcp = matches!(provider, Provider::Claude | Provider::Codex);

        let child = if account.is_some() || provider.has_accounts() {
            // `env` finds the CLI on PATH, so a pane function with the CLI's name never runs. It
            // is one command with no shell syntax, so a fish pane runs it too, and the pane's own
            // variables stay as they were.
            let mut args = vec!["env".to_string()];
            for key in provider.account_env_keys() {
                args.extend(["-u".into(), key.to_string()]);
            }
            args.push("--".into());

            if has_question_mcp {
                args.push(format!(
                    "{}={}",
                    swarm::question::QUESTION_MCP_ENV,
                    swarm::question::QUESTION_MCP_ENABLED
                ));
            }

            args.extend(
                account
                    .iter()
                    .flat_map(|account| &account.env)
                    .map(|(key, value)| format!("{key}={value}")),
            );
            args.extend_from_slice(command);
            swarm::adapter::shell_line(&args)
        } else {
            swarm::adapter::shell_line(command)
        };

        // tmux answers no OSC 7501 probe, so a CLI that sends reports gets a terminal that does
        // when the pane feeds `swarm status-feed`; Codex sends none (ADR 0123).
        // A chair on its own host needs no shim: the host answers the probe and feeds the store,
        // and a shim would drop the host from the chair's env (ADR 0131).
        let child = if adapter.spawn.contains("SWARM_FEED")
            && pty_host.is_none()
            && matches!(provider, Provider::Claude | Provider::Agy | Provider::Pi)
        {
            let pty = [exe, "pty".into(), "--".into()];
            format!("{} {child}", swarm::adapter::shell_line(&pty))
        } else {
            child
        };

        let line = script_line(root, &session_id, agent_id, &format!("{path}{child}"))?;
        Ok(format!("{line}; {hook}"))
    };
    let command = (!use_acp && !options.command.is_empty()).then_some(line);

    let launch = swarm::store::LaunchMetadata {
        runner: options.runner,
        account: options.account.map(|account| account.name.as_str()),
        cli_default_model: options.cli_default_model,
    };

    let spawned = if let Some(failed) = options.replacement {
        failed
            .replace(connection, &adapter, &vars, launch, command)
            .map(|pane| (pane, None))
    } else {
        let line = || {
            // A duplicate launch must not erase a live Pi pane's text or activity (ADR 0131).
            // Replacements clear these files only after committing the new pane.
            if provider == Provider::Pi {
                clear_live_files(root, &session_id, agent_id);
            }
            command.map(|line| line()).transpose()
        };

        register_spawned_pane(
            connection,
            &adapter,
            &session_id,
            agent_id,
            role,
            Some(provider),
            &vars,
            Some(launch),
            line,
        )
    };

    let (pane, ring) = match spawned {
        Ok(result) => result,
        Err(error) => {
            if let Some(files) = acp_files {
                files.cleanup();
            }
            return Err(error);
        }
    };

    if let Some(files) = acp_files {
        files.finish(connection, &session_id, agent_id, &pane);
    }

    // A one-off launch has no profile route, but its Pi home still belongs to this pane.
    if let Some(dir) = options.pi_dir
        && agent_id != "orchestrator"
    {
        let marker = pane_marker(root, &session, agent_id, &pane, PI_SESSIONS_MARKER);
        let sessions = dir.join("sessions");
        if let Some(path) = sessions.to_str()
            && let Err(error) = swarm::paths::write_atomic(&marker, path)
        {
            eprintln!("swarm: could not record the Pi sessions directory: {error}");
        }
    }

    if let Some(text) = ring {
        ring_launch(&adapter, &pane, &text)?;
    }
    println!("{pane}");
    if let Some(account) = account {
        eprintln!("account {}", account.name);
    }
    // The app shows this model until the agent's own log reports one; a new chat writes no log
    // before its first message.
    if let Some(model) = swarm::bus::command_model(options.command) {
        eprintln!("model {model}");
    }
    Ok(pane)
}

fn ring_launch(adapter: &swarm::adapter::Adapter, pane: &str, text: &str) -> CliResult {
    // The leading space keeps the line out of the pane shell's history when the shell ignores
    // such lines (zsh `hist_ignore_space`, bash `ignorespace`, fish by default).
    adapter.run("ring", &[("pane", pane), ("text", &format!(" {text}"))])?;
    Ok(())
}

fn clear_live_files(root: &std::path::Path, session: &str, agent: &str) {
    let live = swarm::bus::pi_live_file(root, session, agent);
    let _ = std::fs::remove_file(swarm::bus::pi_children_file(&live));
    let _ = std::fs::remove_file(live);
}

#[path = "spawn/acp.rs"]
mod acp;

#[path = "spawn/run_files.rs"]
mod run_files;
pub(crate) use run_files::{script_line, swarm_bin};

#[path = "spawn/terminal_host.rs"]
mod terminal_host;
use terminal_host::chat_on_pty;

#[cfg(test)]
#[path = "spawn/tests.rs"]
mod tests;
