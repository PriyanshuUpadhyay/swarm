//! CLI listing.

use super::*;

pub(crate) fn set_chair_for_caller(
    connection: &rusqlite::Connection,
    session_id: &str,
    caller: &str,
    chair: Option<(&str, &str)>,
) -> Result<(), Box<dyn std::error::Error>> {
    if swarm::store::orchestrator_of(connection, session_id)? != caller {
        return Err("swarm: only the orchestrator can set the session chair".into());
    }
    swarm::store::set_chair(connection, session_id, chair)
}

#[derive(serde::Serialize)]
pub(crate) struct AgentListOutput {
    pub(crate) agents: Vec<swarm::bus::Agent>,
    pub(crate) attachable: bool,
}

pub(crate) fn ended_listing(
    connection: &rusqlite::Connection,
    session_id: &str,
) -> Result<AgentListOutput, Box<dyn std::error::Error>> {
    let agents = swarm::store::agents(connection, session_id)?
        .into_iter()
        .map(|row| swarm::bus::Agent::from_store(row, Some(false)))
        .collect();
    Ok(AgentListOutput {
        agents,
        attachable: false,
    })
}

#[derive(PartialEq)]
pub(crate) enum AgentListing {
    All,
    Current,
    ForSwitch,
}

#[cfg(test)]
pub(crate) fn list_agents(
    connection: &mut rusqlite::Connection,
    root: &std::path::Path,
    session_id: &str,
    adapter: &swarm::adapter::Adapter,
) -> Result<AgentListOutput, Box<dyn std::error::Error>> {
    session_listing(connection, root, session_id, adapter, AgentListing::Current)
}

pub(crate) fn session_listing(
    connection: &mut rusqlite::Connection,
    root: &std::path::Path,
    session_id: &str,
    adapter: &swarm::adapter::Adapter,
    mode: AgentListing,
) -> Result<AgentListOutput, Box<dyn std::error::Error>> {
    collect_agents(
        connection,
        root,
        session_id,
        adapter,
        read_pane_list(adapter)?,
        &mut ListingCache::default(),
        mode,
    )
}

/// What one listing leaves for the next, for a caller that lists again and again.
#[derive(Default)]
pub(crate) struct ListingCache {
    /// Each pane's last screen read, by (adapter, pane, provider): the unix second before the
    /// read started, and what it read.
    screens: std::collections::HashMap<(String, String, Option<Provider>), (i64, ListingScreen)>,
    /// When each adapter's `list` last failed. It runs again after LIST_RETRY.
    failed_lists: std::collections::HashMap<String, std::time::Instant>,
}

/// How long a failed `list` waits before it runs again, so an adapter whose server is down does
/// not start a process and log an error on every listing.
const LIST_RETRY: std::time::Duration = std::time::Duration::from_secs(30);

/// The longest a kept screen read stands in for a new one. The Claude prompt check also reads the
/// transcript log, which can change while the screen prints nothing.
const SCREEN_REUSE_S: i64 = 10;

fn screen_key(
    adapter: &swarm::adapter::Adapter,
    pane: &str,
    provider: Option<Provider>,
) -> (String, String, Option<Provider>) {
    (adapter.name.clone(), pane.to_string(), provider)
}

/// The `activity=<unix s>` token on `pane`'s line of a pane list, the last time its window
/// printed. An adapter without it gets a new screen read on every listing.
fn pane_activity(listing: &str, pane: &str) -> Option<i64> {
    let line = listing
        .lines()
        .find(|line| line.split_whitespace().next() == Some(pane))?;
    line.split_whitespace()
        .find_map(|token| token.strip_prefix("activity=")?.parse().ok())
}

fn pi_children_active(root: &std::path::Path, session: &str, agent: &str) -> bool {
    std::fs::read_to_string(swarm::bus::pi_children_file(&swarm::bus::pi_live_file(
        root, session, agent,
    )))
    .ok()
    .and_then(|text| text.parse::<libc::pid_t>().ok())
    // Ignore a stale marker if the pane's Pi process exited without cleanup.
    .is_some_and(|pid| pid > 1 && unsafe { libc::kill(pid, 0) } == 0)
}

/// The adapter's `list` output, or None when it fails before the deadline.
pub(crate) fn read_pane_list(
    adapter: &swarm::adapter::Adapter,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    pane_list_result(adapter, adapter.run("list", &[]))
}

fn pane_list_result(
    adapter: &swarm::adapter::Adapter,
    result: Result<String, Box<dyn std::error::Error>>,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    match result {
        Ok(listing) => Ok(Some(listing)),
        Err(error) => {
            adapter.check_deadline()?;
            eprintln!("swarm: {}", error.to_string().replace(['\r', '\n'], " "));
            Ok(None)
        }
    }
}

pub(crate) fn current_warning(row: &swarm::store::AgentRow, now: i64) -> bool {
    let sent = swarm::screen::held_by_send(row.sent_at, row.state_at, None, now);
    let working = row.state == Some(AgentState::Working)
        && swarm::screen::fresh_own_report(row.state_source, row.state_at, now);
    !(sent || working)
}

pub(crate) fn list_agents_from(
    connection: &mut rusqlite::Connection,
    root: &std::path::Path,
    session_id: &str,
    adapter: &swarm::adapter::Adapter,
    listing: Option<String>,
    cache: &mut ListingCache,
) -> Result<AgentListOutput, Box<dyn std::error::Error>> {
    collect_agents(
        connection,
        root,
        session_id,
        adapter,
        listing,
        cache,
        AgentListing::All,
    )
}

fn collect_agents(
    connection: &mut rusqlite::Connection,
    root: &std::path::Path,
    session_id: &str,
    adapter: &swarm::adapter::Adapter,
    listing: Option<String>,
    cache: &mut ListingCache,
    mode: AgentListing,
) -> Result<AgentListOutput, Box<dyn std::error::Error>> {
    let for_switch = mode == AgentListing::ForSwitch;
    let rows = swarm::store::agents(connection, session_id)?;
    let now = unix_now()?;

    let alive: Vec<Option<bool>> = rows
        .iter()
        .map(|row| {
            row.pane.as_deref().and_then(|pane| {
                listing
                    .as_deref()
                    .map(|list| swarm::adapter::listing_has_pane(list, pane))
            })
        })
        .collect();

    // A session with no chair yet still lists; it has no one to report to.
    let chair = swarm::store::orchestrator_of(connection, session_id).ok();
    // A chair that `session new` registered names its CLI only on the session, so its screen is
    // read with the provider `provider_of` resolves. The row's own provider stays as listed.
    let chair_provider = chair.as_ref().and_then(|chair| {
        swarm::store::provider_of(connection, session_id, chair)
            .ok()
            .flatten()
    });

    let providers: Vec<_> = rows
        .iter()
        .map(|row| {
            if Some(&row.id) == chair.as_ref() {
                chair_provider
            } else {
                row.provider
                    .as_ref()
                    .and_then(swarm::providers::StoredProvider::known)
            }
        })
        .collect();

    // The screen check (ADR 0021) reads each live pane once per listing, all at the same
    // time, so six agents cost about one capture.
    // A pane whose window printed nothing since its last read keeps that read for up to
    // SCREEN_REUSE_S, so the app's 1 s listing starts no process for an idle pane.
    let screens: Vec<(Option<ListingScreen>, bool)> = std::thread::scope(|scope| {
        let reads: Vec<_> = rows
            .iter()
            .zip(&alive)
            .zip(&providers)
            .map(|((row, alive), provider)| {
                let (Some(true), Some(pane)) = (alive, row.pane.as_deref()) else {
                    return Err(Box::new((None, false)));
                };
                let provider = *provider;

                let kept = listing
                    .as_deref()
                    .and_then(|list| pane_activity(list, pane))
                    .and_then(|activity| {
                        cache
                            .screens
                            .get(&screen_key(adapter, pane, provider))
                            .filter(|(read_at, _)| {
                                activity < *read_at && now - read_at < SCREEN_REUSE_S
                            })
                    })
                    .map(|(_, read)| read.clone());
                if let Some(kept) = kept {
                    return Err(Box::new((Some(kept), false)));
                }

                Ok(scope.spawn(move || {
                    let screen = read_listing_screen(
                        adapter,
                        pane,
                        provider,
                        row.log.as_deref(),
                        row.state.as_ref(),
                    );
                    (screen, true)
                }))
            })
            .collect();

        reads
            .into_iter()
            .map(|read| match read {
                Ok(handle) => handle.join().unwrap_or((None, false)),
                Err(done) => *done,
            })
            .collect()
    });

    for ((row, provider), (screen, fresh)) in rows.iter().zip(&providers).zip(&screens) {
        if let (true, Some(pane), Some(screen)) = (*fresh, row.pane.as_deref(), screen) {
            cache
                .screens
                .insert(screen_key(adapter, pane, *provider), (now, screen.clone()));
        }
    }

    // All reads must finish in time; a due ring below can run past their deadline.
    adapter.check_deadline()?;
    let mut swarm_questions = swarm::question::active_by_agent(root, session_id)?;

    let mut chair_row_idle = false;
    let mut agents = Vec::new();
    for (((mut row, alive), (screen, fresh)), provider) in
        rows.into_iter().zip(alive).zip(screens).zip(providers)
    {
        let (mut screen, mut prompt, queue, usage_limit) = match screen {
            Some(((screen, prompt, queue), limit)) => (Some(screen), prompt, queue, limit),
            None => (None, None, None, None),
        };

        let swarm_question = (alive != Some(false))
            .then(|| swarm_questions.remove(&row.id))
            .flatten()
            .filter(|request| request.pane == row.pane);
        if let Some(request) = &swarm_question {
            screen = Some(AgentState::waiting(Some(WaitKind::Question)));
            prompt = Some(swarm::question::to_prompt(request));
        }

        let screen = screen.as_ref();
        let switch_state = if for_switch {
            swarm::screen::switch_state_override(
                row.state.as_ref(),
                row.state_at,
                row.state_source,
                row.sent_at,
                screen,
                usage_limit.is_some(),
                now,
            )
        } else {
            None
        };

        // The old warning may still be visible while a newer send or hook starts a turn.
        let usage_limit =
            usage_limit.filter(|_| switch_state.is_none() && current_warning(&row, now));

        let (state, write) = if switch_state.is_some() {
            (switch_state, None)
        } else if swarm::screen::held_by_send(row.sent_at, row.state_at, screen, now) {
            (Some(AgentState::Working), None)
        } else {
            swarm::screen::resolve(
                provider,
                row.state.as_ref(),
                row.state_at,
                row.state_source,
                screen,
                now,
            )
        };

        // Native child activity overlays an idle Pi pane, without persisting over OSC or
        // overriding a prompt, blocked state, error, or dead pane.
        let (state, write) = if provider == Some(Provider::Pi)
            && alive == Some(true)
            && prompt.is_none()
            && matches!(state, Some(AgentState::Done { .. } | AgentState::Idle))
            && pi_children_active(root, session_id, &row.id)
        {
            (Some(AgentState::Working), None)
        } else {
            (state, write)
        };

        // The app runs no `swarm sweep`, and a ring typed while the CLI still starts is lost,
        // so the listing it polls rings a due message again once the pane shows it idle. A
        // fresh hook outranks the screen, so a turn it reports gets no ring typed into it.
        let idle = screen == Some(&AgentState::Idle)
            && prompt.is_none()
            && !state.as_ref().is_some_and(AgentState::busy);
        if Some(&row.id) == chair.as_ref() {
            chair_row_idle = idle;
        }

        // A ring held for a question goes as soon as the question is gone, even while the agent
        // works, as its first ring would have; `ring_pane` checks the question again.
        let question_gone = screen
            .is_some_and(|screen| !matches!(screen, AgentState::Waiting { .. }))
            && prompt.is_none()
            && !matches!(state, Some(AgentState::Waiting { .. }));
        let held = || {
            swarm::store::ring_held(connection, session_id, &row.id).unwrap_or_else(|error| {
                eprintln!("swarm: {error}");
                false
            })
        };

        if !for_switch
            && (idle || (question_gone && held()))
            && let Some(pane) = row.pane.as_deref()
            && let Err(error) = Bus::new(connection, root, adapter, session_id).rering_if_due(
                &row.id,
                pane,
                Proof::Later,
            )
        {
            eprintln!("swarm: {error}");
        }

        if !for_switch && let Some(seen) = write {
            let updated = swarm::store::set_screen_state(
                connection,
                session_id,
                &row.id,
                seen,
                now,
                swarm::store::ReadState {
                    state: row.state.as_ref(),
                    source: row.state_source,
                    at: row.state_at,
                },
            );

            match updated {
                Ok(true) => {
                    if matches!(seen, AgentState::Waiting { .. })
                        && !matches!(row.state, Some(AgentState::Waiting { .. }))
                        && let Err(error) = notice_blocked(connection, session_id, &row.id, None)
                    {
                        eprintln!("swarm: {error}");
                    }

                    (row.state_at, row.state_source, row.state) =
                        (Some(now), Some(Source::Screen), Some(seen.clone()));
                }
                Ok(false) => {} // A newer hook report won; the next listing shows it.
                Err(error) => eprintln!("swarm: {error}"),
            }
        }

        let state_kind = matches!(state, Some(AgentState::Waiting { .. }))
            .then(|| {
                swarm_question
                    .as_ref()
                    .map(|_| WaitKind::Question)
                    .or_else(|| row.state.as_ref().and_then(AgentState::kind))
            })
            .flatten();

        if provider == Some(Provider::Claude)
            && let Some(prompt) = &mut prompt
            && !prompt.id.starts_with(swarm::question::PROMPT_ID_PREFIX)
        {
            tag_permission_prompt(root, session_id, &row.id, prompt)?;
        }

        // Pi can write a transcript without sending a status report. Probe on fresh
        // screen reads only, and save the first match so later listings skip the scan.
        if fresh
            && !for_switch
            && provider == Some(Provider::Pi)
            && chair.as_ref() != Some(&row.id)
            && row.log.as_deref().is_none_or(str::is_empty)
            && let Some(pane) = row.pane.as_deref()
            && let Some(path) = worker_log_path(root, session_id, &row)
        {
            match swarm::store::fill_pi_worker_log(connection, session_id, &row.id, pane, &path) {
                Ok(true) => row.log = Some(path.to_string_lossy().into_owned()),
                Ok(false) => {}
                Err(error) => eprintln!("swarm: {error}"),
            }
        }

        let mut agent = swarm::bus::Agent::from_store(row, alive);
        agent.state = state;
        agent.state_kind = state_kind;
        agent.log = agent.log.map(resolved_agent_log);
        agent.prompt = prompt;
        agent.usage_limit = usage_limit;
        agent.queue = queue;
        agents.push(agent);
    }

    let output = AgentListOutput {
        agents,
        attachable: adapter.attach.is_some(),
    };
    if for_switch {
        return Ok(output);
    }

    // The app runs no `swarm sweep`, so its listing also settles rings and reports lost messages
    // and stalls, after its state writes. The app kills the listing at 20 s, so none of its rings
    // waits for proof; the next pass settles them. A report rings the chair's stored pane, which a
    // restarted tmux server can give to another pane, and its Enter would answer a
    // question on the chair's screen, so it waits for a listing that shows the chair's pane idle,
    // the same check as the re-ring above. Rings and settling take seconds, so the chair's screen
    // is read again right before the report.
    if let Err(error) =
        Bus::new(connection, root, adapter, session_id).settle_rings(Proof::Later, &mut Vec::new())
    {
        eprintln!("swarm: {error}");
    }

    // The chair's screen is read again only when there is a report to send. A failed query
    // counts as one, so the report below prints its error.
    let reports_due = chair.as_ref().is_none_or(|chair| {
        swarm::store::unreported_lost(connection, session_id, chair)
            .map_or(true, |lost| !lost.is_empty())
    }) || swarm::store::stalls(connection, session_id)
        .map_or(true, |stalls| !stalls.is_empty());
    let chair_still_idle = chair_row_idle
        && reports_due
        && chair_idle(connection, adapter, session_id).unwrap_or_else(|error| {
            eprintln!("swarm: {error}");
            false
        });

    if chair_still_idle {
        let mut reports = Bus::named(connection, root, &adapter.name, session_id);
        for error in [
            reports.report_lost(Proof::Later),
            reports.report_stalls(Proof::Later),
        ]
        .into_iter()
        .filter_map(Result::err)
        {
            eprintln!("swarm: {error}");
        }
    }
    Ok(output)
}

mod all;
pub(crate) use all::*;

#[cfg(test)]
#[test]
fn a_new_send_or_fresh_hook_hides_an_old_limit() {
    use super::test_support::{CODER, ring_session};
    let (root, mut db, session) = ring_session(
        "listed-limit",
        Some("claude"),
        "ring = true\nscreen = cat '{screen}'",
        include_str!("../../tests/fixtures/screens/claude-usage-limit.txt"),
    );
    let adapter = swarm::adapter::load(&root, "fake").unwrap();
    let now = unix_now().unwrap();

    for (state_at, sent_at, expected) in [
        (now - 20, Some(now), false),
        (now, None, false),
        (now - 20, None, true),
    ] {
        swarm::store::set_state(
            &db,
            &session,
            CODER,
            &AgentState::Working,
            Source::Hook,
            state_at,
        )
        .unwrap();
        swarm::store::mark_sent(&db, &session, CODER, sent_at).unwrap();

        let row = list_agents_from(
            &mut db,
            &root,
            &session,
            &adapter,
            Some("%2 claude".into()),
            &mut ListingCache::default(),
        )
        .unwrap()
        .agents
        .into_iter()
        .find(|a| a.id == CODER)
        .unwrap();

        assert_eq!(row.state.as_ref(), Some(&AgentState::Working));
        assert_eq!(
            row.usage_limit.is_some(),
            expected,
            "{state_at} {sent_at:?}"
        );
    }
    std::fs::remove_dir_all(root).unwrap();
}

#[cfg(test)]
#[path = "listing/live_order_tests.rs"]
mod live_order_tests;

#[cfg(test)]
#[path = "listing/tests_1.rs"]
mod tests_1;

#[cfg(test)]
#[path = "listing/tests_2.rs"]
mod tests_2;
