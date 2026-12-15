//! Agent records, panes, and provider settings.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::cognitive_complexity
)]

use super::*;
use crate::agent_state::{AgentState, Source, WaitKind};
use crate::providers::{Provider, StoredProvider};

pub fn add_agent(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
    role: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    connection.execute(
        "INSERT INTO agent (id, session_id, role) VALUES (?1, ?2, ?3)",
        (agent_id, session_id, role),
    )?;
    Ok(())
}

pub fn remove_agent(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    connection.execute(
        "DELETE FROM agent WHERE session_id = ?1 AND id = ?2",
        (session_id, agent_id),
    )?;
    Ok(())
}

pub fn set_provider(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
    provider: Provider,
) -> Result<(), Box<dyn std::error::Error>> {
    connection.execute(
        "UPDATE agent SET provider = ?3 WHERE session_id = ?1 AND id = ?2",
        (session_id, agent_id, provider.id()),
    )?;
    Ok(())
}

/// **An empty pane is refused here rather than stored.** A stale adapter answered `self` with
/// nothing, `add_agent` wrote that nothing, and the chat said `no pane recorded` at the first
/// message instead of at registration. The guard is on the write because every caller can be
/// handed an empty answer by its adapter, `spawn_agent` included.
pub fn set_pane(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
    pane_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    if pane_id.trim().is_empty() {
        return Err(format!("swarm: adapter gave no pane for {agent_id}").into());
    }
    let moves_orchestrator = is_lead(connection, session_id, agent_id);
    connection.execute(
        "UPDATE agent AS existing
         SET pane_id = CASE WHEN existing.session_id = ?2 AND existing.id = ?3 THEN ?1 ELSE NULL END
         WHERE (existing.session_id = ?2 AND existing.id = ?3)
            OR (?4 AND existing.pane_id = ?1 AND existing.session_id != ?2 AND EXISTS (
                SELECT 1 FROM session AS previous
                JOIN session AS target ON target.id = ?2
                WHERE previous.id = existing.session_id
                  AND previous.adapter IS target.adapter
            ))",
        (pane_id, session_id, agent_id, moves_orchestrator),
    )?;
    crate::hud::signal_changed();
    Ok(())
}

/// The session and orchestrator whose pane this is. `set_pane` keeps an orchestrator's pane in one
/// session of an adapter, so only a pane shared by two adapters needs the newest-session order.
pub fn orchestrator_at_pane(
    connection: &Connection,
    pane_id: &str,
) -> Result<Option<(String, String)>, Box<dyn std::error::Error>> {
    use rusqlite::OptionalExtension;
    Ok(connection
        .query_row(
            "SELECT agent.session_id, agent.id FROM agent
             JOIN session ON session.id = agent.session_id
             WHERE agent.pane_id = ?1
               AND (agent.role = 'orchestrator' OR agent.id = 'orchestrator')
               AND session.archived_at IS NULL
             ORDER BY session.created_at DESC, session.id DESC LIMIT 1",
            [pane_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

pub fn pane_of(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let pane: Option<String> = connection.query_row(
        "SELECT pane_id FROM agent WHERE session_id = ?1 AND id = ?2",
        (session_id, agent_id),
        |r| r.get(0),
    )?;
    Ok(pane)
}

/// The pane of an agent a command acts on. Unlike `pane_of`, an agent the session does not hold is
/// an error that names it, not the raw "Query returned no rows".
pub fn require_pane(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    use rusqlite::OptionalExtension;
    let row: Option<Option<String>> = connection
        .query_row(
            "SELECT pane_id FROM agent WHERE session_id = ?1 AND id = ?2",
            (session_id, agent_id),
            |r| r.get(0),
        )
        .optional()?;
    match row {
        None => Err(format!("swarm: no agent {agent_id} in this session").into()),
        Some(pane) => pane.ok_or_else(|| format!("swarm: no pane recorded for {agent_id}").into()),
    }
}

/// How long a `working` report counts without a newer one. A turn reports at each tool call, and an
/// agent that died keeps its last report, so the usage HUD stops showing it after this. A wait
/// sends no reports while it lasts, so a `blocked` agent counts while its pane is open (ADR 0147).
const WORKING_FOR_S: i64 = 600;

/// The number of `agents` in `state` (`working` or `blocked`), by provider. Counting the one list
/// that is also printed keeps the counts and the list from disagreeing.
pub fn agents_by_provider(
    agents: &[RunningAgent],
    state: &AgentState,
) -> std::collections::BTreeMap<String, i64> {
    let mut counts = std::collections::BTreeMap::new();
    for agent in agents.iter().filter(|agent| agent.state.same_report(state)) {
        *counts
            .entry(agent.provider.as_str().to_owned())
            .or_insert(0) += 1;
    }
    counts
}

/// One agent with a pane that is `blocked`, or that reported `working` within `WORKING_FOR_S`. A chair with
/// no provider of its own runs under its session's chair provider.
#[derive(Debug, serde::Serialize)]
pub struct RunningAgent {
    pub id: String,
    /// An agent id is unique only inside its session.
    pub session: String,
    pub provider: StoredProvider,
    pub model: Option<String>,
    pub account: Option<String>,
    pub state: AgentState,
}

/// Blocked first, then by session and id. Not by report time: each tool call reports, so the HUD's
/// model tags and chips would reshuffle on every poll.
pub fn running_agents(
    connection: &Connection,
) -> Result<Vec<RunningAgent>, Box<dyn std::error::Error>> {
    let mut statement = connection.prepare(
        "SELECT * FROM (
             SELECT agent.id, agent.session_id,
                    COALESCE(agent.provider,
                             CASE WHEN agent.role = 'orchestrator' OR agent.id = 'orchestrator'
                                  THEN session.chair_provider END) AS provider,
                    agent.model, agent.account, agent.state
             FROM agent JOIN session ON session.id = agent.session_id
             WHERE agent.pane_id IS NOT NULL
               AND (agent.state = 'blocked'
                    OR (agent.state = 'working' AND agent.state_at >= unixepoch() - ?1)))
         WHERE provider IS NOT NULL
         ORDER BY state = 'blocked' DESC, session_id, id",
    )?;
    let rows = statement.query_map([WORKING_FOR_S], |r| {
        Ok(RunningAgent {
            id: r.get(0)?,
            session: r.get(1)?,
            provider: StoredProvider::parse(r.get(2)?),
            model: r.get(3)?,
            account: r.get(4)?,
            state: AgentState::from_sql(&r.get::<_, String>(5)?, None, None)
                .ok_or(rusqlite::Error::InvalidQuery)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The CLI that runs in an agent's pane. A chair's row names none, so it is the session's
/// `chair_provider`.
pub fn provider_of(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
) -> Result<Option<Provider>, Box<dyn std::error::Error>> {
    Ok(stored_provider_of(connection, session_id, agent_id)?.and_then(|name| name.known()))
}

/// Hook reports must also reject mismatches with old, unknown provider names.
pub fn stored_provider_of(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
) -> Result<Option<StoredProvider>, Box<dyn std::error::Error>> {
    let provider: Option<String> = connection.query_row(
        "SELECT COALESCE(agent.provider,
                         CASE WHEN agent.role = 'orchestrator' OR agent.id = 'orchestrator'
                              THEN session.chair_provider END)
         FROM agent JOIN session ON session.id = agent.session_id
         WHERE agent.session_id = ?1 AND agent.id = ?2",
        (session_id, agent_id),
        |r| r.get(0),
    )?;
    Ok(provider.map(StoredProvider::parse))
}

#[derive(Debug)]
pub struct AgentRow {
    pub id: String,
    pub role: String,
    pub pane: Option<String>,
    pub provider: Option<StoredProvider>,
    pub created_at: i64,
    pub state: Option<AgentState>,
    pub state_at: Option<i64>,
    pub state_source: Option<Source>,
    /// When the owner last sent it a prompt (`mark_sent`).
    pub sent_at: Option<i64>,
    /// The agent's reported or discovered chat log; kept after the agent ends.
    pub log: Option<String>,
    pub profile: Option<String>,
    pub runner: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
    pub account: Option<String>,
    pub cost_usd: Option<f64>,
    pub tokens: Option<i64>,
}

pub struct ChairRun {
    pub model: Option<String>,
    pub effort: Option<String>,
}

/// Reads the resumed chair's run, or a new branch's same-CLI parent if it had no model.
pub fn previous_chair_run(
    connection: &Connection,
    session_id: &str,
    provider: Provider,
    resume: bool,
) -> rusqlite::Result<Option<ChairRun>> {
    let sql = "SELECT run.model, run.effort FROM session AS s
               LEFT JOIN agent AS own ON own.session_id = s.id AND own.id = 'orchestrator'
               LEFT JOIN session AS parent ON parent.id = s.branch_of AND parent.chair_provider = ?2
               JOIN agent AS run ON run.id = 'orchestrator' AND run.session_id = CASE
                   WHEN ?3 AND own.id IS NOT NULL THEN s.id
                   WHEN own.id IS NULL THEN parent.id END
               WHERE s.id = ?1 AND (run.session_id = s.id OR run.model IS NULL)";

    connection
        .query_row(sql, (session_id, provider.id(), resume), |row| {
            Ok(ChairRun {
                model: row.get(0)?,
                effort: row.get(1)?,
            })
        })
        .optional()
}

pub struct LaunchMetadata<'a> {
    pub runner: &'a crate::config::Runner,
    pub account: Option<&'a str>,
    pub cli_default_model: bool,
}

/// Store the runner selected by launch; absent account means the provider's own login.
pub fn set_launch(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
    profile: &str,
    runner: &crate::config::Runner,
    account: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    set_launch_metadata(
        connection,
        session_id,
        agent_id,
        profile,
        LaunchMetadata {
            runner,
            account,
            cli_default_model: false,
        },
    )
}

/// A CLI-default launch records no runner label and leaves any known model intact.
pub fn set_launch_metadata(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
    profile: &str,
    launch: LaunchMetadata<'_>,
) -> Result<(), Box<dyn std::error::Error>> {
    let named = (!launch.cli_default_model).then_some(launch.runner);

    connection.execute(
        "UPDATE agent SET profile = ?3, runner = ?4, model = coalesce(?5, model), effort = ?6, account = ?7
         WHERE session_id = ?1 AND id = ?2",
        (
            session_id,
            agent_id,
            profile,
            named.map(crate::config::Runner::label),
            named.map(|runner| runner.model.as_str()),
            &launch.runner.effort,
            launch.account,
        ),
    )?;
    Ok(())
}

/// Discovery runs outside the write lock. A replacement pane or a newer report wins.
pub fn fill_pi_worker_log(
    connection: &Connection,
    session: &str,
    agent: &str,
    pane: &str,
    log: &Path,
) -> rusqlite::Result<bool> {
    let changed = connection.execute(
        "UPDATE agent SET log = ?4
         WHERE session_id = ?1 AND id = ?2 AND pane_id = ?3 AND provider = 'pi'
           AND (log IS NULL OR log = '')",
        (session, agent, pane, log.to_string_lossy()),
    )?;
    Ok(changed == 1)
}

/// Record the chat log a provider hook reported for an agent.
pub fn set_log(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
    log: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    // Keep each log's cursor across path changes; claude_usage resets only a log that shrinks.
    connection.execute(
        "UPDATE agent SET log = ?3 WHERE session_id = ?1 AND id = ?2",
        (session_id, agent_id, log.to_string_lossy()),
    )?;
    Ok(())
}

/// The session's seats. The board's paneless sender is not a seat, so the app shows no column for it.
pub fn agents(
    connection: &Connection,
    session_id: &str,
) -> Result<Vec<AgentRow>, Box<dyn std::error::Error>> {
    let mut statement = connection.prepare(
        "SELECT id, role, pane_id, provider, created_at, state, state_at, state_source, state_detail, state_kind,
                log, profile, runner, model, effort, account, cost_usd, tokens, sent_at
         FROM agent WHERE session_id = ?1 AND role != 'board' ORDER BY id",
    )?;
    let rows = statement.query_map([session_id], |row| {
        let state: Option<String> = row.get(5)?;
        let kind = row
            .get::<_, Option<String>>(9)?
            .as_deref()
            .and_then(WaitKind::parse);
        let detail = row.get(8)?;
        Ok(AgentRow {
            id: row.get(0)?,
            role: row.get(1)?,
            pane: row.get(2)?,
            provider: row.get::<_, Option<String>>(3)?.map(StoredProvider::parse),
            created_at: row.get(4)?,
            state: state
                .as_deref()
                .and_then(|state| AgentState::from_sql(state, kind, detail)),
            state_at: row.get(6)?,
            state_source: row
                .get::<_, Option<String>>(7)?
                .as_deref()
                .and_then(Source::parse),
            log: row.get(10)?,
            profile: row.get(11)?,
            runner: row.get(12)?,
            model: row.get(13)?,
            effort: row.get(14)?,
            account: row.get(15)?,
            cost_usd: row.get(16)?,
            tokens: row.get(17)?,
            sent_at: row.get(18)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

pub fn clear_pane(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    connection.execute(
        // A closed agent reports nothing, so it shows as ended rather than its last state.
        "UPDATE agent SET pane_id = NULL, state = NULL, state_at = NULL, state_source = NULL,
         state_detail = NULL, state_kind = NULL WHERE session_id = ?1 AND id = ?2",
        (session_id, agent_id),
    )?;
    crate::hud::signal_changed();
    Ok(())
}

/// Session agents that have a pane, except the caller, as (agent_id, pane_id) by id.
pub fn live_children(
    connection: &Connection,
    session_id: &str,
    except: &str,
) -> Result<Vec<(String, String)>, Box<dyn std::error::Error>> {
    let mut statement = connection.prepare(
        "SELECT id, pane_id FROM agent WHERE session_id = ?1 AND pane_id IS NOT NULL AND id != ?2 ORDER BY id",
    )?;
    let rows = statement.query_map((session_id, except), |r| Ok((r.get(0)?, r.get(1)?)))?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// Whether `agent_id` is the session's orchestrator; a read error reads as no.
pub fn is_lead(connection: &Connection, session_id: &str, agent_id: &str) -> bool {
    orchestrator_of(connection, session_id).is_ok_and(|lead| lead == agent_id)
}

pub fn orchestrator_of(
    connection: &Connection,
    session_id: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let id = connection
        .query_row(
            "SELECT id FROM agent
             WHERE session_id = ?1 AND (role = 'orchestrator' OR id = 'orchestrator')
             ORDER BY id = 'orchestrator' DESC LIMIT 1",
            [session_id],
            |r| r.get(0),
        )
        .map_err(|_| format!("session {session_id} has no orchestrator"))?;
    Ok(id)
}
