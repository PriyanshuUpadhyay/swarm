//! Agent state reports and guarded screen updates.

#![deny(
    clippy::wildcard_enum_match_arm,
    clippy::match_wildcard_for_single_variants,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::cognitive_complexity
)]

use super::*;
use crate::agent_state::{AgentState, Source, WaitKind};

/// Record an agent's reported state; `now` is unix seconds. The table's CHECKs refuse unknown
/// states, sources, and invalid block kinds. A kindless block keeps the kind of an existing block;
/// every other state write replaces it. Returns `Some` with the state it replaced (None when the
/// agent had no state yet), read in the same immediate transaction, so two hooks that race cannot both see one
/// change (a notice is sent once per change, ADR 0044). Returns None and writes nothing when the
/// session holds no such agent.
///
/// An agent's own `done` does not replace its own `error`: a turn that an API error ends
/// (Claude `StopFailure`) can be followed by an idle report that would hide the failure.
/// The next turn starts with `working`.
pub fn set_state(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
    state: &AgentState,
    source: Source,
    now: i64,
) -> Result<Option<Option<AgentState>>, Box<dyn std::error::Error>> {
    let transaction =
        rusqlite::Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
    commit_state(transaction, session_id, agent_id, state, source, now)
}

/// A hook checks the pane and updates its log in this same write transaction. Commit before
/// notifying the HUD so readers can see the new state.
pub fn commit_state(
    transaction: rusqlite::Transaction<'_>,
    session_id: &str,
    agent_id: &str,
    state: &AgentState,
    source: Source,
    now: i64,
) -> Result<Option<Option<AgentState>>, Box<dyn std::error::Error>> {
    use rusqlite::OptionalExtension;
    let Some(old): Option<Option<String>> = transaction
        .query_row(
            "SELECT state FROM agent WHERE session_id = ?1 AND id = ?2",
            (session_id, agent_id),
            |row| row.get(0),
        )
        .optional()?
    else {
        // The chair's session log can arrive before its agent row.
        transaction.commit()?;
        return Ok(None);
    };

    transaction.execute(
        &format!(
            "UPDATE agent SET state = ?3, state_source = ?4, state_detail = ?5,
            state_kind = CASE WHEN ?3 = 'blocked' AND ?6 IS NULL AND state = 'blocked'
                              THEN state_kind ELSE ?6 END, state_at = ?7,
            turn_at = {}
         WHERE session_id = ?1 AND id = ?2
           AND NOT (?3 = 'done' AND ?4 IN ('hook', 'host')
                    AND state IS 'error' AND state_source IN ('hook', 'host'))",
            turn_at_sql("?7")
        ),
        (
            session_id,
            agent_id,
            state.as_sql(),
            source.as_str(),
            state.detail(),
            state.kind().map(WaitKind::as_str),
            now,
        ),
    )?;

    transaction.commit()?;
    // A turn reports `working` at each tool call; only a change of state moves the HUD.
    let old = old
        .as_deref()
        .and_then(|name| AgentState::from_sql(name, None, None));
    if !old.as_ref().is_some_and(|old| old.same_report(state))
        || matches!(state, AgentState::Waiting { .. })
    {
        crate::hud::signal_changed();
    }
    Ok(Some(old))
}

/// A launch may speak before spawn returns its pane. Once the launch metadata is set,
/// an empty pane means it was retired. Check within the transaction that writes the report.
pub fn pane_matches(
    connection: &Connection,
    session: &str,
    agent: &str,
    pane: Option<&str>,
    before_registration: bool,
) -> rusqlite::Result<bool> {
    connection.query_row(
        "SELECT CASE WHEN pane_id IS NULL THEN ?4 AND profile IS NULL ELSE pane_id IS ?3 END
         FROM agent WHERE session_id = ?1 AND id = ?2",
        (session, agent, pane, before_registration),
        |row| row.get(0),
    )
}

/// Clear only the pane observed by the sweeper or the exiting process. A pane that exits
/// before registration can still match its own id if registration won the race.
pub fn clear_pane_at(
    connection: &Connection,
    session: &str,
    agent: &str,
    pane: &str,
    before_registration: bool,
) -> Result<bool, Box<dyn std::error::Error>> {
    let tx = rusqlite::Transaction::new_unchecked(connection, TransactionBehavior::Immediate)?;
    if !pane_matches(&tx, session, agent, Some(pane), before_registration)? {
        return Ok(false);
    }

    clear_pane(&tx, session, agent)?;
    tx.commit()?;
    Ok(true)
}

/// The new `turn_at` of an update that sets state `?3` at time `now`. Working or blocked
/// starts a turn from an idle state; asking or answering within an active turn keeps its start.
fn turn_at_sql(now: &str) -> String {
    format!(
        "CASE WHEN ?3 IN ('working', 'blocked') AND state IS NOT 'working' AND state IS NOT 'blocked'
              THEN {now} ELSE turn_at END"
    )
}

/// When the agent's current turn began (ADR 0147), or None before its first turn; see
/// `turn_at_sql`. Both a hook report and a screen check can start a turn.
pub fn turn_at(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
) -> rusqlite::Result<Option<i64>> {
    use rusqlite::OptionalExtension;
    Ok(connection
        .query_row(
            "SELECT turn_at FROM agent WHERE session_id = ?1 AND id = ?2",
            (session_id, agent_id),
            |row| row.get(0),
        )
        .optional()?
        .flatten())
}

/// The stored report a listing read before it checked the screen.
#[derive(Default)]
pub struct ReadState<'a> {
    pub state: Option<&'a AgentState>,
    pub source: Option<Source>,
    pub at: Option<i64>,
}

/// A screen check's write, applied only while the row still holds the report it read: a hook
/// that lands between the listing's read and this write keeps its newer report, also within the
/// same second, because state, source, and kind take part in the compare. Returns whether the row
/// changed.
pub fn set_screen_state(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
    state: &AgentState,
    now: i64,
    read: ReadState<'_>,
) -> Result<bool, Box<dyn std::error::Error>> {
    let changed = connection.execute(
        &format!("UPDATE agent SET state = ?3, state_source = 'screen', state_detail = ?4, state_kind = NULL, state_at = ?5,
            turn_at = {}
         WHERE session_id = ?1 AND id = ?2
           AND state IS ?6 AND state_source IS ?7 AND state_at IS ?8 AND state_kind IS ?9", turn_at_sql("?5")),
        (
            session_id,
            agent_id,
            state.as_sql(),
            state.detail(),
            now,
            read.state.map(AgentState::as_sql),
            read.source.map(Source::as_str),
            read.at,
            read.state.and_then(AgentState::kind).map(WaitKind::as_str),
        ),
    )?;

    if changed == 1 && !read.state.is_some_and(|old| old.same_report(state)) {
        crate::hud::signal_changed();
    }
    Ok(changed == 1)
}

/// Records that the owner sent `agent_id` a prompt at `at`, or None when the send failed; see
/// `screen::held_by_send`.
pub fn mark_sent(
    connection: &Connection,
    session_id: &str,
    agent_id: &str,
    at: Option<i64>,
) -> Result<(), Box<dyn std::error::Error>> {
    connection.execute(
        "UPDATE agent SET sent_at = ?3 WHERE session_id = ?1 AND id = ?2",
        (session_id, agent_id, at),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;
    use crate::agent_state::{AgentState, Source, WaitKind};

    #[test]
    fn sets_state_only_for_one_agent() {
        let connection = seed();
        set_state(
            &connection,
            SESSION,
            CODER,
            &AgentState::Failed(Some("rate_limit".to_owned())),
            Source::Hook,
            42,
        )
        .unwrap();
        let rows = agents(&connection, SESSION).unwrap();

        let coder = rows.iter().find(|row| row.id == CODER).unwrap();
        let orchestrator = rows.iter().find(|row| row.id == ORCHESTRATOR).unwrap();
        assert_eq!(coder.state.as_ref().map(AgentState::as_sql), Some("error"));
        assert_eq!(
            coder.state.as_ref().and_then(AgentState::detail),
            Some("rate_limit")
        );
        assert_eq!(orchestrator.state, None);

        assert_eq!(
            set_state(
                &connection,
                SESSION,
                ORCHESTRATOR,
                &AgentState::DONE,
                Source::Hook,
                42
            )
            .unwrap(),
            Some(None)
        );
        assert_eq!(
            set_state(
                &connection,
                SESSION,
                "ghost",
                &AgentState::waiting(None),
                Source::Hook,
                42
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn an_idle_report_after_an_api_error_keeps_the_failure() {
        let connection = seed();
        let set = |state: &str, detail: Option<&str>| {
            set_state(
                &connection,
                SESSION,
                CODER,
                &AgentState::from_sql(state, None, detail.map(str::to_owned)).unwrap(),
                Source::Hook,
                42,
            )
            .unwrap();
            let rows = agents(&connection, SESSION).unwrap();
            let coder = rows.into_iter().find(|row| row.id == CODER).unwrap();
            coder.state
        };
        set("error", Some("server_error"));
        assert_eq!(
            set("done", None),
            Some(AgentState::Failed(Some("server_error".into())))
        );
        assert_eq!(set("working", None), Some(AgentState::Working));
    }

    #[test]
    fn a_waiting_hook_records_kind_and_a_screen_write_clears_it() {
        let connection = seed();
        for (kind, screen_state) in [("permission", "blocked"), ("question", "done")] {
            set_state(
                &connection,
                SESSION,
                CODER,
                &AgentState::Waiting {
                    kind: Some(WaitKind::parse(kind).unwrap()),
                    detail: Some("prompt".to_owned()),
                },
                Source::Hook,
                100,
            )
            .unwrap();
            let coder = &agents(&connection, SESSION).unwrap()[0];
            assert_eq!(
                coder
                    .state
                    .as_ref()
                    .and_then(AgentState::kind)
                    .map(WaitKind::as_str),
                Some(kind)
            );
            assert_eq!(
                coder.state.as_ref().and_then(AgentState::detail),
                Some("prompt")
            );
            assert!(
                set_screen_state(
                    &connection,
                    SESSION,
                    CODER,
                    &AgentState::from_sql(screen_state, None, None).unwrap(),
                    110,
                    ReadState {
                        state: Some(&AgentState::waiting(Some(WaitKind::parse(kind).unwrap()))),
                        source: Some(Source::Hook),
                        at: Some(100)
                    },
                )
                .unwrap()
            );
            let coder = &agents(&connection, SESSION).unwrap()[0];
            assert_eq!(coder.state.as_ref().and_then(AgentState::kind), None);
            assert_eq!(
                coder.state.as_ref().map(AgentState::as_sql),
                Some(screen_state)
            );
        }
    }

    #[test]
    fn a_kindless_wait_keeps_its_kind_until_the_state_changes() {
        let connection = seed();
        set_state(
            &connection,
            SESSION,
            CODER,
            &AgentState::waiting(Some(WaitKind::Permission)),
            Source::Hook,
            100,
        )
        .unwrap();
        set_state(
            &connection,
            SESSION,
            CODER,
            &AgentState::waiting(None),
            Source::Hook,
            101,
        )
        .unwrap();

        assert_eq!(
            agents(&connection, SESSION).unwrap()[0]
                .state
                .as_ref()
                .and_then(AgentState::kind)
                .map(WaitKind::as_str),
            Some("permission")
        );

        set_state(
            &connection,
            SESSION,
            CODER,
            &AgentState::Working,
            Source::Hook,
            102,
        )
        .unwrap();

        assert_eq!(
            agents(&connection, SESSION).unwrap()[0]
                .state
                .as_ref()
                .and_then(AgentState::kind),
            None
        );
        set_state(
            &connection,
            SESSION,
            CODER,
            &AgentState::waiting(None),
            Source::Hook,
            103,
        )
        .unwrap();

        assert_eq!(
            agents(&connection, SESSION).unwrap()[0]
                .state
                .as_ref()
                .and_then(AgentState::kind),
            None
        );
        {
            let connection = seed();

            set_state(
                &connection,
                SESSION,
                CODER,
                &AgentState::waiting(Some(WaitKind::Permission)),
                Source::Hook,
                100,
            )
            .unwrap();

            set_state(
                &connection,
                SESSION,
                CODER,
                &AgentState::DONE,
                Source::Hook,
                110,
            )
            .unwrap();

            let coder = &agents(&connection, SESSION).unwrap()[0];

            assert_eq!(coder.state.as_ref().map(AgentState::as_sql), Some("done"));
            assert_eq!(coder.state.as_ref().and_then(AgentState::kind), None);
        }
    }

    #[test]
    fn a_screen_write_does_not_overwrite_a_newer_hook_report() {
        let connection = seed();
        set_state(
            &connection,
            SESSION,
            CODER,
            &AgentState::Working,
            Source::Hook,
            100,
        )
        .unwrap();

        // The listing read state_at 100; a hook reports waiting before the screen write lands.
        set_state(
            &connection,
            SESSION,
            CODER,
            &AgentState::waiting(None),
            Source::Hook,
            105,
        )
        .unwrap();

        let read = ReadState {
            state: Some(&AgentState::Working),
            source: Some(Source::Hook),
            at: Some(100),
        };
        let written =
            set_screen_state(&connection, SESSION, CODER, &AgentState::DONE, 110, read).unwrap();
        assert!(!written);
        let coder = agents(&connection, SESSION)
            .unwrap()
            .into_iter()
            .find(|row| row.id == CODER)
            .unwrap();

        assert_eq!(
            coder.state.as_ref().map(AgentState::as_sql),
            Some("blocked")
        );
        assert_eq!(coder.state_source, Some(Source::Hook));
        let waiting = AgentState::waiting(None);
        let latest = ReadState {
            state: Some(&waiting),
            source: Some(Source::Hook),
            at: Some(105),
        };
        assert!(
            set_screen_state(&connection, SESSION, CODER, &AgentState::DONE, 111, latest).unwrap()
        );
        let unset = ReadState::default();

        assert!(
            set_screen_state(
                &connection,
                SESSION,
                ORCHESTRATOR,
                &AgentState::DONE,
                112,
                unset
            )
            .unwrap()
        );
        {
            let connection = seed();

            set_state(
                &connection,
                SESSION,
                CODER,
                &AgentState::waiting(Some(WaitKind::Permission)),
                Source::Hook,
                100,
            )
            .unwrap();

            let waiting = AgentState::waiting(Some(WaitKind::Permission));
            let read = ReadState {
                state: Some(&waiting),
                source: Some(Source::Hook),
                at: Some(100),
            };

            set_state(
                &connection,
                SESSION,
                CODER,
                &AgentState::waiting(Some(WaitKind::Question)),
                Source::Hook,
                100,
            )
            .unwrap();

            assert!(
                !set_screen_state(&connection, SESSION, CODER, &AgentState::DONE, 100, read)
                    .unwrap()
            );

            let coder = &agents(&connection, SESSION).unwrap()[0];
            assert_eq!(
                coder.state.as_ref().map(AgentState::as_sql),
                Some("blocked")
            );
            assert_eq!(
                coder
                    .state
                    .as_ref()
                    .and_then(AgentState::kind)
                    .map(WaitKind::as_str),
                Some("question")
            );
        }
        {
            let connection = seed();

            set_screen_state(
                &connection,
                SESSION,
                CODER,
                &AgentState::Working,
                100,
                ReadState::default(),
            )
            .unwrap();

            // The listing read (working, screen, 100); a hook reports waiting in that same second.
            set_state(
                &connection,
                SESSION,
                CODER,
                &AgentState::waiting(None),
                Source::Hook,
                100,
            )
            .unwrap();

            let read = ReadState {
                state: Some(&AgentState::Working),
                source: Some(Source::Screen),
                at: Some(100),
            };
            assert!(
                !set_screen_state(&connection, SESSION, CODER, &AgentState::DONE, 100, read)
                    .unwrap()
            );
            let coder = agents(&connection, SESSION)
                .unwrap()
                .into_iter()
                .find(|row| row.id == CODER)
                .unwrap();

            assert_eq!(
                coder.state.as_ref().map(AgentState::as_sql),
                Some("blocked")
            );
        }
    }

    #[test]
    fn closing_a_pane_clears_the_agents_state() {
        let connection = seed();
        set_pane(&connection, SESSION, CODER, "%2").unwrap();
        set_state(
            &connection,
            SESSION,
            CODER,
            &AgentState::Waiting {
                kind: Some(WaitKind::Permission),
                detail: Some("quota".to_owned()),
            },
            Source::Hook,
            42,
        )
        .unwrap();
        clear_pane(&connection, SESSION, CODER).unwrap();
        let coder = agents(&connection, SESSION)
            .unwrap()
            .into_iter()
            .find(|row| row.id == CODER)
            .unwrap();
        assert_eq!(coder.pane, None);
        assert_eq!(
            (coder.state, coder.state_at, coder.state_source),
            (None, None, None)
        );
    }
}
