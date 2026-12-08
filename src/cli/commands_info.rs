//! CLI information commands.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;

pub(crate) fn notify(title: &str, body: &str) -> CliResult {
    if title.trim().is_empty() {
        return Err("swarm: notify needs a nonempty title".into());
    }
    // ADR 0044: a worker reports to the chair, and swarm itself notifies when it waits.
    if swarm::host::is_worker(|name| env::var(name).ok()) {
        return Err(
            "swarm: only the chair notifies the owner; send it to the orchestrator with swarm send"
                .into(),
        );
    }
    let connection = swarm::store::open(&swarm::paths::sqlite_db()?)?;
    let caller = identity()
        .ok()
        .filter(|(session, agent)| swarm::store::is_lead(&connection, session, agent));
    swarm::store::add_notice(
        &connection,
        caller.as_ref().map(|(session, _)| session.as_str()),
        caller.as_ref().map(|(_, agent)| agent.as_str()),
        Some(&NoticeKind::Done),
        title,
        body,
    )?;
    start_notify_helper();
    Ok(())
}

pub(crate) fn hud(verb: HudVerb, json: bool) -> CliResult {
    // ADR 0087: the HUD starts at login only after the owner opts in, never from a worker. A
    // restart only reloads a login item the owner installed, so the release scripts run it
    // from any pane. Every other verb is the owner's.
    if !matches!(verb, HudVerb::Status | HudVerb::Restart)
        && swarm::host::is_worker(|name| env::var(name).ok())
    {
        return Err("swarm: only the owner turns the usage HUD on or off".into());
    }
    let home = std::path::PathBuf::from(env::var("HOME")?);
    let status = match verb {
        HudVerb::Install => {
            return Err("swarm: `swarm hud install` is now `swarm setup hud`".into());
        }
        HudVerb::Uninstall => swarm::hud::uninstall(&home)?,
        HudVerb::Restart => swarm::hud::restart(&home)?,
        HudVerb::Status => swarm::hud::status(&home),
    };
    if json {
        return print_json(&Versioned {
            schema: swarm::hud::HUD_SCHEMA,
            body: &status,
        });
    }
    println!(
        "usage HUD: {}, {}",
        if status.installed {
            "starts at login"
        } else {
            "not installed"
        },
        if status.running {
            "running"
        } else {
            "not running"
        }
    );
    Ok(())
}

pub(crate) fn host_context(provider: &str) -> CliResult {
    // A Claude Code session that Pi's bridge runs is a Pi turn; Pi's launch gave its context.
    let provider = Provider::parse(provider)
        .filter(|p| *p != Provider::Pi)
        .ok_or("swarm: host-context requires claude, codex or agy")?
        .id();
    if provider == "claude" && swarm::host::run_by_pi(|name| env::var(name).ok()) {
        return Ok(());
    }
    let mut payload = String::new();
    std::io::Read::read_to_string(&mut std::io::stdin(), &mut payload)?;
    swarm::host::contain_worker_history(provider, &payload, &env_var("HOME")?);
    print!(
        "{}",
        swarm::host::render(
            provider,
            swarm::host::context(provider, |name| match name {
                "SWARM_ROLE" => env::var("SWARM_SESSION_ID")
                    .ok()
                    .zip(env::var("SWARM_AGENT_ID").ok())
                    .and_then(|(session, agent)| seat_role(&session, &agent)),
                _ => env::var(name).ok(),
            })
            .as_deref()
        )
    );
    Ok(())
}

pub(crate) fn roles(command: Option<RolesCommand>) -> CliResult {
    use RolesCommand::*;
    use swarm::config::ProfileAction;
    let (action, revision) = match &command {
        None => {
            return print_json(
                &swarm::config::listing().map_err(|error| format!("swarm: {error}"))?,
            );
        }
        Some(Get { role, provider }) => {
            let (_, resolved, _) = resolve_role(role, *provider, None, false)?;
            println!("{}", serde_json::to_string_pretty(&resolved)?);
            return Ok(());
        }
        Some(Check(_)) => return roles_check(),
        Some(Save { revision, profile }) => {
            let profile = serde_json::from_str(profile)
                .map_err(|error| format!("swarm: profile JSON: {error}"))?;
            let revision = swarm::config::save(profile, &revision.revision)
                .map_err(|error| format!("swarm: {error}"))?;
            return print_json(&serde_json::json!({ "revision": revision }));
        }
        Some(New { name, revision }) => (ProfileAction::New(name), revision),
        Some(Rename { old, new, revision }) => (ProfileAction::Rename(old, new), revision),
        Some(Copy { from, to, revision }) => (ProfileAction::Copy(from, to), revision),
        Some(Delete { name, revision }) => (ProfileAction::Delete(name), revision),
        Some(Reset(revision)) => (ProfileAction::Reset, revision),
        Some(SetMinUsage { pct, revision }) => (ProfileAction::SetMinUsage(*pct), revision),
    };
    let revision = swarm::config::profile_action(action, &revision.revision)
        .map_err(|error| format!("swarm: {error}"))?;
    print_json(&serde_json::json!({ "revision": revision }))
}

pub(crate) fn roles_check() -> CliResult {
    let (config, _) = swarm::config::load().map_err(|error| format!("swarm: {error}"))?;
    let probe = Probe::new(&config, None);
    let profiles: Vec<swarm::config::ProfileCheck> = config
        .profiles
        .iter()
        .map(|profile| swarm::config::ProfileCheck {
            name: profile.name.clone(),
            selection: swarm::config::select(profile, None, |runner| probe.check(runner)),
        })
        .collect();
    print_json(&serde_json::json!({ "profiles": profiles }))
}

pub(crate) fn working() -> CliResult {
    // The usage HUD reads this on each change signal (ADR 0156), so it reads the store and no pane.
    let connection = swarm::store::open(&swarm::paths::sqlite_db()?)?;
    let agents = swarm::store::running_agents(&connection)?;
    print_json(&serde_json::json!({
        "schema": "swarm.working.v2",
        "working": swarm::store::agents_by_provider(&agents, &AgentState::Working),
        "blocked": swarm::store::agents_by_provider(&agents, &AgentState::waiting(None)),
        "agents": agents,
    }))
}

pub(crate) fn usage(format: Option<&str>, provider: Option<Provider>) -> CliResult {
    let deadline = native_read_deadline();
    if let Some(format) = format {
        if format != "openusage" {
            return Err(format!(
                "swarm: unknown usage format {format}; the one format is openusage"
            )
            .into());
        }
        return print_json(&swarm::usage::openusage(
            &swarm::usage::read(deadline)?,
            swarm::usage::now_seconds(),
        ));
    }
    print_json(&Versioned {
        schema: swarm::usage::USAGE_SCHEMA,
        body: &match provider {
            None => swarm::usage::read(deadline)?,
            Some(Provider::Codex) => swarm::usage::refresh_codex(deadline)?,
            Some(Provider::Claude) => swarm::usage::refresh_claude(deadline)?,
            Some(Provider::Agy) => swarm::usage::refresh_agy(deadline)?,
            Some(Provider::Pi) => {
                return Err("swarm: unknown usage provider".into());
            }
        },
    })
}

/// `swarm kit --json | check`: the installed kit's own script gives every fact the Skills page
/// shows, so the page cannot draw a skill that the kit would run another way (ADR 0111).
pub(crate) fn kit(check: bool) -> CliResult {
    let script = swarm::paths::root_dir()?.join("kit/skills/swarm/scripts/preset.py");
    // -I keeps the owner's site packages and cwd out; -B writes no bytecode into the kit.
    let status = std::process::Command::new("python3")
        .arg("-I")
        .arg("-B")
        .arg(&script)
        .arg(if check { "--check" } else { "--json" })
        .status()
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                "swarm kit: python3 not found; the Skills page needs Python 3.11 or newer".into()
            } else {
                format!("swarm kit: {error}")
            }
        })?;
    if !status.success() {
        std::process::exit(status.code().unwrap_or(1));
    }
    Ok(())
}
/// `swarm keys [--json]`, `swarm keys set <NAME>` with the value on stdin, and
/// `swarm keys remove <NAME>`. Only the owner writes a key; a worker only lists them.
pub(crate) fn keys(json: bool, command: Option<KeysCommand>) -> CliResult {
    use std::io::Read;
    match command {
        None => {
            let list = swarm::keys::list();
            if json {
                return print_json(&serde_json::json!({
                    "schema": swarm::keys::KEYS_SCHEMA,
                    "keys": list,
                }));
            }
            for key in list {
                let state = if key.saved { "saved" } else { "not saved" };
                println!("{:<18} {:<10} {}", key.name, state, key.label);
            }
            Ok(())
        }
        Some(command) => {
            if swarm::host::is_worker(|name| env::var(name).ok()) {
                return Err("swarm: only the owner adds, replaces, or removes a key".into());
            }
            match command {
                KeysCommand::Remove { name } => {
                    swarm::keys::remove(&name)?;
                    println!("removed {name}");
                }
                KeysCommand::Set { name } => {
                    let mut value = String::new();
                    std::io::stdin().take(4096).read_to_string(&mut value)?;
                    swarm::keys::save(&name, value.trim_end_matches(['\r', '\n']))?;
                    println!("saved {name}");
                }
            }
            Ok(())
        }
    }
}
