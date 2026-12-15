//! CLI launch.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;

pub(super) mod pi;

/// Only launches selected by a profile can be switched automatically.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct ProfileRoute {
    pub pane: String,
    pub runner: String,
    pub cwd: std::path::PathBuf,
    #[serde(default)]
    pub tried: Vec<String>,
}

/// Record the model Pi actually starts so the route and the account refer to the same login.
pub(crate) fn expand_pi_default(runner: &mut swarm::config::Runner) {
    if runner.provider == Provider::Pi
        && runner.model == "default"
        && let Some(model) = swarm::providers::pi_default_model()
    {
        runner.model = model;
    }
}

pub(crate) fn launch(
    root: &std::path::Path,
    connection: &mut rusqlite::Connection,
    options: LaunchOptions,
    mode: LaunchMode,
) -> CliResult {
    if let Some(home) = env::var_os("HOME")
        && let Some(notice) =
            swarm::plugin::stale_notice(&stale_plugin_copies(&std::path::PathBuf::from(home)))
    {
        use std::io::Write;
        let _ = writeln!(std::io::stderr(), "{notice}");
    }

    let LaunchOptions {
        agent_id,
        role,
        replace_failed_pane,
        failed_at,
        failed_seq,
        failed_log_sha256,
        failed_detail_sha256,
        provider: mut requested_provider,
        model,
        effort,
        account,
        cwd,
        automated,
    } = options;

    let (agent_id, role) = (agent_id.as_str(), role.as_str());
    let (mut requested_model, mut effort) = (model.as_deref(), effort.as_deref());
    if !swarm::bus::valid_agent_id(agent_id) {
        return Err(format!("swarm: bad agent id {agent_id}").into());
    }
    if let Some(reason) = swarm::bus::launch_refusal(env::var("SWARM_AGENT_ID").ok().as_deref()) {
        return Err(reason.into());
    }
    // Fail before any trust write, so a stray launch outside a session changes nothing.
    let session = session_id()?;
    let cli_default = matches!(mode, LaunchMode::CliDefault);
    let repeat_default =
        matches!(&mode, LaunchMode::Fresh { force: false, extra } if extra.is_empty());
    let (resume, force, extra) = match mode {
        LaunchMode::Fresh { force, extra } => (None, force, extra),
        LaunchMode::CliDefault => (None, false, Vec::new()),
        LaunchMode::Resume => {
            let session = session_id()?;
            // A pane that ended with its host, such as a stopped tmux server, ran no exit
            // hook, so its id stays on the chair. The adapter's listing is the truth.
            let pane = swarm::store::agents(connection, &session)?
                .into_iter()
                .find(|agent| agent.id == "orchestrator")
                .and_then(|agent| agent.pane);
            if let Some(pane) = pane
                && !swarm::adapter::load(root, &adapter_name())?.has_pane(&pane)?
            {
                swarm::store::clear_pane(connection, &session, "orchestrator")?;
            }
            (
                Some(resume_target(connection, &session)?),
                false,
                Vec::new(),
            )
        }
    };

    // A plain Resume uses the role runner if it exists. Otherwise keep the last model and
    // level (ADR 0110), or repeat a no-model Pi or AGY start.
    if let Some((provider, _)) = &resume {
        requested_provider = Some(*provider);
    }

    let no_runner = |provider: Provider| {
        swarm::config::load().is_ok_and(|(config, _)| {
            config
                .profile(role)
                .is_ok_and(|profile| !profile.runners.iter().any(|r| r.provider == provider))
        })
    };

    let provider = requested_provider;
    let can_repeat_default = matches!(provider, Some(Provider::Pi | Provider::Agy));
    let stored = match provider {
        Some(provider)
            if role == "chat"
                && agent_id == "orchestrator"
                && requested_model.is_none()
                && !cli_default
                && (resume.is_some() || (can_repeat_default && repeat_default))
                && no_runner(provider) =>
        {
            swarm::store::previous_chair_run(
                connection,
                &session_id()?,
                provider,
                resume.is_some(),
            )?
        }
        _ => None,
    };

    let cli_default = cli_default
        || (can_repeat_default && stored.as_ref().is_some_and(|run| run.model.is_none()));
    if let Some(run) = &stored
        && (run.model.is_some() || cli_default)
    {
        requested_model = run.model.as_deref();
        effort = effort.or(run.effort.as_deref());
    }

    let cwd = cwd.map_or_else(env::current_dir, Ok)?;
    let cwd = std::fs::canonicalize(&cwd)
        .map_err(|error| format!("swarm: bad --cwd {}: {error}", cwd.display()))?;

    let replacement = if let Some(pane) = replace_failed_pane {
        if !matches!(account, AccountPick::Auto) {
            return Err("swarm: a replacement requires automatic account selection".into());
        }

        let turn = FailedTurn {
            pane,
            at: failed_at.ok_or("swarm: replacement needs --failed-at")?,
            seq: failed_seq.ok_or("swarm: replacement needs --failed-seq")?,
            log_sha256: failed_log_sha256.ok_or("swarm: replacement needs --failed-log-sha256")?,
            detail_sha256: failed_detail_sha256,
        };
        Some(FailedPane::check(
            root, connection, &session, agent_id, role, &cwd, turn,
        )?)
    } else {
        None
    };

    // CLI-default mode keeps the one-off provider settings without using a role model.
    let model = requested_model.or(cli_default.then_some("default"));
    let ordinary_profile = (repeat_default || resume.is_some())
        && model.is_none()
        && effort.is_none()
        && matches!(account, AccountPick::Auto);

    let (mut runner, probe): (swarm::config::Runner, Probe) = match model {
        // A one-off model runs exactly that runner, with no fallback (ADR 0033). It keeps the
        // role's runner for that provider, so its sandbox and permission stay (ADR 0163).
        Some(model) => {
            let (config, _) = swarm::config::load().map_err(|error| format!("swarm: {error}"))?;
            let profile = config
                .profile(role)
                .map_err(|error| format!("swarm: {error}"))?;

            let provider = match requested_provider {
                Some(provider) => provider,
                None if role == "chat" => {
                    return Err("swarm: a chat --model needs --provider".into());
                }
                None => profile
                    .runners
                    .first()
                    .map(|runner| runner.provider)
                    .ok_or_else(|| {
                        format!("swarm: {role}: profile has no runner; add --provider")
                    })?,
            };

            let runner = if replacement.is_some() {
                replacement_runner(
                    profile,
                    provider,
                    model,
                    effort.ok_or("swarm: replacement needs --effort")?,
                )?
            } else {
                swarm::config::one_off(profile, provider, model)
                    .map_err(|error| format!("swarm: {error}"))?
            };
            (runner, Probe::new(&config, Some(account.as_str())))
        }

        None => {
            let (runner, _, probe) = resolve_role(
                role,
                requested_provider,
                Some(account.as_str()),
                true,
                resume.is_some(),
            )?;
            (runner, probe)
        }
    };

    if !cli_default {
        expand_pi_default(&mut runner);
    }
    // A switch keeps the chat and changes only its run, so the effort is the owner's pick.
    if let Some(effort) = effort {
        if !runner.provider.info().efforts.contains(&effort) {
            return Err(format!("swarm: --effort {effort} is not a level of this CLI").into());
        }
        runner.effort = effort.into();
    }
    if let Some(failed) = &replacement {
        failed.check_next(&runner)?;
    }

    let account_deadline = probe.deadline;
    if let Some(reason) = swarm::bus::fable_refusal(agent_id, role, &runner.model) {
        return Err(reason.into());
    }

    let home = swarm::paths::home()?;
    let mut command = if cli_default {
        swarm::bus::argv_with_cli_default(agent_id, role, &runner, &home, &cwd)?
    } else {
        let host = replacement
            .as_ref()
            .and_then(|failed| failed.host.as_deref());
        swarm::bus::argv_with_pty_host(agent_id, role, &runner, &home, &cwd, host)?
    };

    let kind = runner.provider;
    let mut extra = swarm::bus::extra_args(kind, &extra, force)?;
    if let Some((original, id)) = &resume {
        if kind != *original {
            return Err(format!("swarm: cannot resume {original} history with {kind}; switch model with a file handoff instead").into());
        }
        extra = resume_args(kind, id);
    }

    // Trust and pane environment must use the same native pick.
    // A provider with no account source launches on its CLI's own login, so `auto` means
    // nothing there; the chat profile passes it whichever runner starts.
    let picked = match kind.account_provider(&runner.model) {
        Some(account_kind) => {
            let requested = account.as_str();
            let mut cache = probe.accounts.borrow_mut();
            let accounts = cache.entry(account_kind).or_insert_with(|| {
                pick_accounts(
                    account_kind,
                    account_deadline,
                    matches!(account, AccountPick::Auto),
                )
            });
            // Codex keeps a session in one account's home. Auto stays there; a named other
            // account gets a copy of the session first, so the chat moves with its history.
            let (owner, moved) = match &resume {
                Some((Provider::Codex, id)) => {
                    let list = accounts
                        .as_ref()
                        .map_err(|error| format!("swarm: {error}"))?;
                    let (owner, rollout) =
                        swarm::profiles::native::codex_rollout(&list.accounts, id).ok_or_else(
                            || format!("swarm: session {id} is not in any codex account"),
                        )?;
                    if matches!(account, AccountPick::Auto) || requested == owner.name {
                        (Some(owner.name.clone()), None)
                    } else {
                        (None, Some((owner.home.clone(), rollout)))
                    }
                }
                _ => (None, None),
            };
            let picked = select_account(
                account_kind,
                owner.as_deref().unwrap_or(requested),
                Some(&runner.model),
                probe.min_usage_left_pct,
                accounts.as_ref().map_err(Clone::clone),
            )?;
            if let (Some((from, rollout)), Some(to)) = (&moved, &picked) {
                move_codex_session(connection, from, rollout, &to.home)?;
            }
            // pi reads a Codex account from `PI_CODEX_HOME`, not `CODEX_HOME` (ADR 0081).
            if kind == Provider::Pi && account_kind == Provider::Codex {
                picked.map(|mut account| {
                    account.env = swarm::providers::pi_codex_env(&account.name, &account.home);
                    account
                })
            } else {
                picked
            }
        }
        None => None,
    };
    let mut pane_dir = cwd.clone();
    let user_home = std::path::PathBuf::from(env_var("HOME")?);
    // A manual chair's folder pick gives consent for that one folder (ADR 0043).
    // Automation has no such pick, but still honors the owner's standing consent.
    let consent = if standing_consent() {
        TrustConsent::Standing
    } else if agent_id == "orchestrator" && !automated {
        TrustConsent::Picked
    } else {
        TrustConsent::Ask
    };
    let launch_trust = LaunchTrust {
        store: connection,
        consent,
        // Auto keeps the base rule for a launch with no account: a file that cannot take the
        // entry is a warning. Only a named account must get it.
        required: picked.is_some() && matches!(account, AccountPick::Named(_)),
        cwd: &cwd,
    };
    // Codex and AGY have no per-launch hook to name their chair, and the app lists and reads a
    // chat only by its chair provider. Their session id comes later with their log.
    if matches!(kind, Provider::Codex | Provider::Agy) && agent_id == "orchestrator" {
        // A new chair has a new session, so the old id goes; a hook keeps a log only when it
        // names the chair's id (set_chair_log).
        if resume.is_none() {
            swarm::store::set_chair(connection, &session_id()?, None)?;
        }
        swarm::store::set_chair_provider(connection, &session_id()?, kind)?;
    }
    let mut pi_dir = None;
    match kind {
        Provider::Codex | Provider::Agy => match trust_target(&cwd, &user_home) {
            Ok(target) if kind == Provider::Codex => {
                // A selected account needs trust in its own Codex home.
                let homes = if let Some(account) = &picked {
                    vec![std::path::PathBuf::from(&account.home)]
                } else {
                    codex_homes(&user_home)?
                };
                launch_trust.run(
                    Provider::Codex,
                    &target,
                    &homes,
                    swarm::bus::codex_trust_plan,
                )?;
            }
            Ok(target) => {
                // AGY has no accounts, and its one settings file must take the entry.
                let agy = LaunchTrust {
                    required: true,
                    ..launch_trust
                };
                let settings = vec![agy_settings(&user_home)];
                agy.run(
                    Provider::Agy,
                    &target,
                    &settings,
                    swarm::bus::agy_trust_plan,
                )?;
            }
            Err(reason) => eprintln!(
                "swarm: not pre-trusting for {}: {reason}; its question shows in the chat",
                kind.id()
            ),
        },
        Provider::Pi => {
            // pi has no hooks. It takes the session id swarm gives it, so its log is found by
            // that id, and it reads the host contract from its system prompt (ADR 0086).
            // A resume opens the stored session, which `session new` may have named.
            let id = match (&resume, &replacement) {
                (Some((_, id)), _) => id.clone(),
                (None, Some(failed)) => failed.launch_id.clone(),
                (None, None) => format!("{session}-{agent_id}"),
            };
            let dir = cwd.join(swarm::providers::pi_agent_dir(&user_home));
            let args = pi::launch_args(
                root,
                &dir,
                &session,
                agent_id,
                &id,
                role,
                picked
                    .as_ref()
                    .is_some_and(|account| account.env.contains_key("PI_CODEX_HOME")),
            )?;
            pi_dir = Some(dir);
            extra.splice(0..0, args);
            if agent_id == "orchestrator" {
                swarm::store::set_chair(connection, &session, Some((kind.id(), &id)))?;
            }
        }
        Provider::Claude => {
            // The app hides the chair's pane, so a trust dialog there waits for nobody. The
            // chair runs in cwd itself, as a resuming child does (ADR 0008).
            if agent_id != "orchestrator" {
                let (dir, args) =
                    swarm::bus::claude_child(agent_id, &cwd, &extra, &uuid::Uuid::now_v7());
                // A checked-out repo can commit `.herdr` or `.herdr/workers` as a link, and
                // trusting where it points could trust any folder, such as `/`. The check
                // stops create_dir_all from making dirs through a committed link. A resuming
                // child runs in cwd itself, so nothing below cwd is checked for it.
                for path in dir.ancestors().take_while(|path| *path != cwd) {
                    if std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_symlink()) {
                        return Err(format!(
                            "swarm: {} is a symlink; refusing to trust where it points",
                            path.display()
                        )
                        .into());
                    }
                }
                std::fs::create_dir_all(&dir)?;
                pane_dir = std::fs::canonicalize(&dir)?;
                // cwd is canonical, so a link made after the check still shows here.
                if pane_dir != dir {
                    return Err(format!(
                        "swarm: {} resolves to {}; refusing to trust it",
                        dir.display(),
                        pane_dir.display()
                    )
                    .into());
                }
                extra = args;
            }
            // The app lets the owner pick any folder for a chair, such as $HOME or a shared
            // one, and consent covers only a folder that passes the check (ADR 0043), so a
            // chair or a seat gets the entry only where Codex and AGY may be pre-trusted.
            if let Err(reason) = trust_target(&cwd, &user_home) {
                eprintln!(
                    "swarm: not pre-trusting for claude: {reason}; its question shows in the chat"
                );
            } else {
                let configs = vec![user_home.join(".claude.json")];
                launch_trust.run(
                    Provider::Claude,
                    &pane_dir,
                    &configs,
                    swarm::bus::claude_trust_plan,
                )?;
            }
        }
    }
    command.extend(extra);
    // Every adapter's spawn verb opens the pane in the working directory it runs in.
    env::set_current_dir(&pane_dir)?;

    let pane = spawn_agent(
        connection,
        root,
        agent_id,
        role,
        SpawnOptions {
            provider: kind,
            pi_dir: pi_dir.as_deref(),
            account: picked.as_ref(),
            command: &command,
            runner: &runner,
            cli_default_model: cli_default,
            replacement: replacement.as_ref(),
        },
        account_deadline,
    )?;

    let path = profile_path(root, &session, agent_id);
    if ordinary_profile {
        let marker = ProfileRoute {
            pane,
            cwd,
            runner: runner.label(),
            tried: Vec::new(),
        };

        if let Err(error) = serde_json::to_string(&marker)
            .map_err(std::io::Error::other)
            .and_then(|text| swarm::paths::write_atomic(&path, &text))
        {
            eprintln!("swarm: could not record the profile launch: {error}");
        }
    } else if replacement.is_none() {
        let _ = std::fs::remove_file(path);
    }

    // A resumed chat is open again, and an imported one now has panes the app reaches.
    if resume.is_some() {
        swarm::store::set_sessions_archived(connection, std::slice::from_ref(&session), false)?;
        connection.execute(
            "UPDATE session SET adapter = ?2 WHERE id = ?1 AND adapter IS NULL",
            (&session, adapter_name()),
        )?;
    }
    Ok(())
}
