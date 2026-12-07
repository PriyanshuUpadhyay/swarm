//! CLI pane commands.
#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used
)]

use super::*;

pub(crate) fn pane_commands(connection: &rusqlite::Connection, agent_id: &str) -> CliResult {
    let session_id = session_id()?;
    let (cwd, chair_provider): (String, Option<String>) = connection.query_row(
        "SELECT cwd, chair_provider FROM session WHERE id = ?1",
        [&session_id],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let agent = swarm::store::agents(connection, &session_id)?
        .into_iter()
        .find(|agent| agent.id == *agent_id)
        .ok_or("swarm: unknown agent")?;
    let provider = agent
        .provider
        .or_else(|| {
            chair_provider
                .filter(|_| agent_id == "orchestrator")
                .map(swarm::providers::StoredProvider::parse)
        })
        .and_then(|name| name.known())
        .ok_or("swarm: this agent's CLI is unknown")?;
    let account_provider = agent
        .model
        .as_deref()
        .and_then(|model| provider.account_provider(model));
    let env = match (agent.account.as_deref(), account_provider) {
        (Some(name), Some(account_provider)) => {
            swarm::profiles::native::launch_env(account_provider, name)?
        }
        _ => Default::default(),
    };
    // ponytail: the store keeps no folder per agent, so a child launched with another
    // --cwd gets the chat folder's list. Store the launch folder if that shows up wrong.
    let deadline = swarm::profiles::native::deadline(15);
    print_json(&swarm::commands::list(
        provider,
        &env,
        std::path::Path::new(&cwd),
        deadline,
    ))
}

pub(crate) fn type_into(
    root: &std::path::Path,
    connection: &mut rusqlite::Connection,
    agent_id: &str,
) -> CliResult {
    let text = std::io::read_to_string(std::io::stdin())?;
    if text.trim().is_empty() {
        return Err("swarm: empty text".into());
    }
    let session_id = session_id()?;
    let pane = swarm::store::require_pane(connection, &session_id, agent_id)?;
    let adapter = swarm::adapter::load(root, &adapter_name())?;
    if !adapter.has_pane(&pane)? {
        return Err("swarm: this chat's pane has closed; start a new chat or switch model".into());
    }
    // Marked before typing, which takes a second or more, so the row turns at once.
    let now = unix_now()?;
    swarm::store::mark_sent(connection, &session_id, agent_id, Some(now))?;
    let typed = type_text(
        connection,
        &adapter,
        root,
        &session_id,
        agent_id,
        &pane,
        &text,
    );
    if typed.is_err() {
        swarm::store::mark_sent(connection, &session_id, agent_id, None)?;
    }
    typed
}
