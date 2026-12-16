//! CLI session commands.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;

pub(crate) fn session_new(
    root: &std::path::Path,
    connection: &mut rusqlite::Connection,
    talk_mode: TalkMode,
    chair: Option<&str>,
) -> CliResult {
    let from_env;
    let chair = if let Some(value) = chair {
        parse_chair(value)?
    } else {
        from_env = env_chair();
        from_env
            .as_ref()
            .map(|(provider, id)| (provider.as_str(), id.as_str()))
    };
    let adapter = adapter_name();
    let session = swarm::store::create_session(
        connection,
        talk_mode,
        &env::current_dir()?,
        chair,
        Some(&adapter),
    )?;
    record_pi_log(connection, &session, chair)?;
    // A chair in a plain tmux pane is registered here, so it needs no ids of
    // its own. The app's `tmux-swarm` chair is launched as an agent instead. A child pane
    // already has an agent id, and registering it would take its pane from its own session.
    if env::var_os("SWARM_AGENT_ID").is_none() && adapter == "tmux" && own_pane().is_ok() {
        add_agent(
            connection,
            root,
            &adapter,
            &session,
            "orchestrator",
            "orchestrator",
        )?;
    }
    println!("{session}");
    Ok(())
}

pub(crate) fn session_chair(connection: &rusqlite::Connection, value: &str) -> CliResult {
    let (session_id, agent_id) = identity()?;
    let chair = parse_chair(value)?;
    set_chair_for_caller(connection, &session_id, &agent_id, chair)?;
    record_pi_log(connection, &session_id, chair)?;
    Ok(())
}

pub(crate) fn sessions(connection: &rusqlite::Connection, archived: bool) -> CliResult {
    let mut sessions = Vec::new();
    for row in swarm::store::sessions_with_archived(connection, archived)? {
        let chair_log = resolved_chair_log(&row);
        if let Some(path) = &chair_log {
            let path_text = path.to_string_lossy();
            if row.chair_log.as_deref() != Some(path_text.as_ref()) {
                swarm::store::set_chair_log(connection, &row.id, path)?;
            }
        }
        sessions.push(swarm::bus::Session {
            id: row.id,
            talk_mode: row.talk_mode,
            adapter: row.adapter,
            cwd: row.cwd,
            created_at: row.created_at,
            chair_provider: row.chair_provider,
            chair_id: row.chair_id,
            chair_log: chair_log.map(|path| path.to_string_lossy().into_owned()),
            continuation_of: row.continuation_of,
            branch_of: row.branch_of,
            agents: row.agents,
            messages: row.messages,
            last_message_at: row.last_message_at,
            archived_at_s: row.archived_at,
        });
    }
    print_json(&swarm::bus::SessionList { sessions })
}

pub(crate) fn agents(
    root: &std::path::Path,
    connection: &mut rusqlite::Connection,
    mode: AgentListing,
) -> CliResult {
    // SwarmCLIBus gives CapturedProcess 20 s; reserve 2 s for startup, DB work, and JSON.
    const LIST_BUDGET: std::time::Duration = std::time::Duration::from_secs(18);
    if mode == AgentListing::All {
        let listings = all_agent_listings(connection, root, LIST_BUDGET)?;
        return print_json(&listings);
    }
    let session_id = session_id()?;
    if swarm::store::adapter_of(connection, &session_id)?
        .as_deref()
        .is_some_and(|name| !swarm::adapter::exists(root, name))
    {
        return print_json(&ended_listing(connection, &session_id)?);
    }
    let mut adapter = swarm::adapter::load(root, &adapter_name())?;
    if mode == AgentListing::Current {
        adapter.deadline = Some(std::time::Instant::now() + LIST_BUDGET);
    }
    let listing = session_listing(connection, root, &session_id, &adapter, mode)?;
    print_json(&listing)
}

pub(crate) fn messages(
    root: &std::path::Path,
    connection: &rusqlite::Connection,
    after: i64,
) -> CliResult {
    let messages = swarm::store::messages(connection, &session_id()?, after)?
        .into_iter()
        .map(|row| swarm::bus::Message {
            seq: row.seq,
            sender: row.sender,
            recipient: row.recipient,
            kind: row.kind,
            body: std::fs::read_to_string(root.join(row.body_path)).ok(),
            created_at: row.created_at,
            read: row.read,
            delivery: row.delivery,
        })
        .collect();
    print_json(&swarm::bus::MessageList { messages })
}
