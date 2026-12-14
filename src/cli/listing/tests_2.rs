//! Tests for CLI listing.

use super::*;

mod cases {
    use super::*;
    use crate::cli::test_support::*;

    #[test]
    fn switch_checks_a_stored_error_against_the_live_turn() {
        let working = include_str!("../../../tests/fixtures/screens/claude-working.txt");
        let idle = include_str!("../../../tests/fixtures/screens/claude-idle.txt");
        let limit = include_str!("../../../tests/fixtures/screens/claude-usage-limit.txt");
        let (root, mut db, session) = ring_session(
            "switch-error",
            Some("claude"),
            "ring = true\nscreen = cat '{screen}'",
            working,
        );
        let adapter = swarm::adapter::load(&root, "fake").unwrap();

        let now = unix_now().unwrap();
        let older = now - swarm::screen::SEND_HOLD_S - 1;
        let error = AgentState::Failed(None);

        for (screen, at, sent, expected) in [
            (working, Some(now), Some(now), AgentState::Working),
            (idle, Some(now), Some(now), AgentState::Working),
            ("", None, None, AgentState::Working),
            (idle, Some(older - 1), Some(older), AgentState::Idle),
            (idle, Some(older), Some(older), error.clone()),
            (idle, Some(now), Some(older), error.clone()),
            (limit, Some(older - 1), Some(older), error.clone()),
            (limit, Some(now), Some(now - 1), error.clone()),
            (limit, Some(now), None, error),
        ] {
            std::fs::write(root.join("screen"), screen).unwrap();

            db.execute(
                "UPDATE agent SET state = 'error', state_source = 'hook', state_at = ?1,
                                  sent_at = ?2 WHERE id = ?3",
                (at, sent, CODER),
            )
            .unwrap();

            let listing =
                session_listing(&mut db, &root, &session, &adapter, AgentListing::ForSwitch)
                    .unwrap();
            let coder = listing.agents.iter().find(|row| row.id == CODER).unwrap();
            assert_eq!(coder.state.as_ref(), Some(&expected), "{at:?} {sent:?}");
            assert_eq!(coder.usage_limit.is_some(), screen == limit);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_switch_waits_for_a_retry_before_trusting_a_visible_usage_limit() {
        use AgentListing::{Current, ForSwitch};
        use AgentState::{Failed, Working};

        let claude = include_str!("../../../tests/fixtures/screens/claude-usage-limit.txt");
        let codex = include_str!("../../../tests/fixtures/screens/codex-usage-limit.txt");
        for (provider, screen, source) in [
            (Provider::Claude, claude, Source::Hook),
            (Provider::Codex, codex, Source::Screen),
        ] {
            let (root, mut db, session) = ring_session(
                "switch-limit",
                Some(provider.as_str()),
                "ring = true\nscreen = cat '{screen}'",
                screen,
            );
            let adapter = swarm::adapter::load(&root, "fake").unwrap();
            let now = unix_now().unwrap();
            let older = now - swarm::screen::SEND_HOLD_S;
            let mut listed = |mode, at, sent| {
                swarm::store::set_state(&db, &session, CODER, &Failed(None), source, at).unwrap();
                swarm::store::mark_sent(&db, &session, CODER, Some(sent)).unwrap();
                let listing = session_listing(&mut db, &root, &session, &adapter, mode).unwrap();
                let coder = listing
                    .agents
                    .into_iter()
                    .find(|row| row.id == CODER)
                    .unwrap();
                (coder.state, coder.usage_limit.is_some())
            };
            let held = (Some(Working), false);
            let stopped = (Some(Failed(None)), true);
            assert_eq!(
                [listed(ForSwitch, now - 1, now), listed(ForSwitch, now, now)],
                [held.clone(), held],
                "{provider} screen: {:?}",
                swarm::screen::read_pane(Some(provider), screen)
            );
            assert_eq!(listed(ForSwitch, older, older), stopped);
            assert_eq!(listed(Current, now, now), stopped);
            std::fs::remove_dir_all(root).unwrap();
        }
    }

    #[test]
    fn a_poll_that_sees_the_old_codex_failure_does_not_end_the_switch_hold() {
        use AgentListing::{Current, ForSwitch};

        let limit = include_str!("../../../tests/fixtures/screens/codex-usage-limit.txt");
        let failure = include_str!("../../../tests/fixtures/screens/codex-failed.txt");
        for screen in [limit, failure] {
            let (root, mut db, session) = ring_session(
                "switch-after-poll",
                Some("codex"),
                "ring = true\nscreen = cat '{screen}'",
                screen,
            );
            let adapter = swarm::adapter::load(&root, "fake").unwrap();

            let now = unix_now().unwrap();
            let working = AgentState::Working;
            swarm::store::set_state(&db, &session, CODER, &working, Source::Hook, now - 20)
                .unwrap();
            swarm::store::mark_sent(&db, &session, CODER, Some(now - 1)).unwrap();

            let mut listed = |mode| {
                let listing = session_listing(&mut db, &root, &session, &adapter, mode).unwrap();
                let coder = listing.agents.iter().find(|row| row.id == CODER).unwrap();
                (
                    coder.state.as_ref().map(AgentState::as_sql),
                    coder.usage_limit.is_some(),
                )
            };
            let poll = listed(Current);
            let switch = listed(ForSwitch);
            std::fs::remove_dir_all(root).unwrap();
            assert_eq!(poll.0, Some("error"));
            assert_eq!(switch, (Some("working"), false));
        }
    }

    #[test]
    fn a_pane_that_printed_nothing_since_its_read_keeps_that_read() {
        let root = std::env::temp_dir().join(format!("swarm-kept-screen-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(root.join("adapters")).unwrap();
        let (list, reads) = (root.join("list"), root.join("reads"));
        let idle = root.join("idle");
        std::fs::write(
            &idle,
            include_str!("../../../tests/fixtures/screens/claude-idle.txt"),
        )
        .unwrap();
        std::fs::write(
            root.join("adapters").join("kept.conf"),
            format!(
                "self = true\nspawn = true\nring = true\nlist = cat '{}'\nclose = true\ncapture = true\nscreen = echo >> '{}'; cat '{}'\n",
                list.display(),
                reads.display(),
                idle.display()
            ),
        )
        .unwrap();
        let mut connection = swarm::store::open(&root.join("swarm.db")).unwrap();
        let session =
            swarm::store::create_session(&connection, TalkMode::Lane, &root, None, Some("kept"))
                .unwrap();
        swarm::store::add_agent(&connection, &session, CODER, "code").unwrap();
        swarm::store::set_pane(&connection, &session, CODER, "%1").unwrap();
        swarm::store::set_provider(&connection, &session, CODER, Provider::Claude).unwrap();
        let mut cache = ListingCache::default();
        let mut list_with = |line: String| {
            std::fs::write(&list, line).unwrap();
            let listings = all_agent_listings_kept(
                &mut connection,
                &root,
                std::time::Duration::from_secs(30),
                &mut cache,
            )
            .unwrap();
            assert_eq!(listings[&session].agents[0].alive, Some(true));
            std::fs::read_to_string(&reads)
                .unwrap_or_default()
                .lines()
                .count()
        };
        let later = unix_now().unwrap() + 60;
        assert_eq!(list_with("%1 node activity=0".into()), 1);
        assert_eq!(
            list_with("%1 node activity=0".into()),
            1,
            "no output since the read"
        );
        assert_eq!(
            list_with(format!("%1 node activity={later}")),
            2,
            "new output"
        );
        assert_eq!(list_with("%1 node".into()), 3, "no activity token");
        assert_eq!(list_with("%1 node".into()), 4);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn a_failed_pane_list_waits_before_it_runs_again() {
        let root = std::env::temp_dir().join(format!("swarm-list-retry-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(root.join("adapters")).unwrap();
        let runs = root.join("runs");
        std::fs::write(
            root.join("adapters").join("down.conf"),
            format!(
                "self = true\nspawn = true\nring = true\nlist = echo >> '{}'; false\nclose = true\ncapture = true\n",
                runs.display()
            ),
        )
        .unwrap();
        let mut connection = swarm::store::open(&root.join("swarm.db")).unwrap();
        let session =
            swarm::store::create_session(&connection, TalkMode::Lane, &root, None, Some("down"))
                .unwrap();
        swarm::store::add_agent(&connection, &session, CODER, "code").unwrap();
        swarm::store::set_pane(&connection, &session, CODER, "%1").unwrap();
        let mut cache = ListingCache::default();
        for _ in 0..2 {
            let listings = all_agent_listings_kept(
                &mut connection,
                &root,
                std::time::Duration::from_secs(30),
                &mut cache,
            )
            .unwrap();
            assert_eq!(listings[&session].agents[0].alive, None);
        }
        assert_eq!(std::fs::read_to_string(&runs).unwrap().lines().count(), 1);
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A listing reads every unarchived session, and a restarted tmux server can give a
    /// stored pane id to another pane. So the listing sends a report only while the adapter lists
    /// the chair's pane.
    #[test]
    fn a_listing_sends_no_report_while_the_chairs_pane_is_not_listed() {
        let (root, mut connection, session) = ring_session(
            "stall-listing",
            None,
            "ring = true\nscreen = cat '{screen}'",
            include_str!("../../../tests/fixtures/screens/claude-idle.txt"),
        );
        swarm::store::set_pane(&connection, &session, ORCHESTRATOR, "%1").unwrap();
        swarm::store::set_chair(&connection, &session, Some(("claude", "chair-id"))).unwrap();
        let ask = send_task(&root, &mut connection, &session);
        connection
            .execute_batch(
                "UPDATE message SET delivery = 'hook', rung_at = unixepoch() - 30,
                                    seen_at = unixepoch() - 20",
            )
            .unwrap();
        let now = unix_now().unwrap();
        swarm::store::set_state(
            &connection,
            &session,
            CODER,
            &AgentState::DONE,
            Source::Hook,
            now,
        )
        .unwrap();
        let adapter = swarm::adapter::load(&root, "fake").unwrap();

        swarm::store::set_pane(&connection, &session, ORCHESTRATOR, "%9").unwrap();
        list_agents(&mut connection, &root, &session, &adapter).unwrap();
        assert!(chair_mail(&connection, &session).is_empty());
        swarm::store::set_pane(&connection, &session, ORCHESTRATOR, "%1").unwrap();
        list_agents(&mut connection, &root, &session, &adapter).unwrap();
        assert_eq!(
            chair_mail(&connection, &session),
            [(CODER.to_string(), format!("stall:unacked:{ask}"))]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A switch check must leave the due ring and report alone. A normal listing rings,
    /// then checks the chair's screen again in case a question now blocks the report.
    #[test]
    fn a_switch_check_skips_rings_and_reports_but_a_normal_listing_rechecks_the_chair() {
        // The coder's re-ring stands in for the gap: the fake ring puts a question on the screen
        // that the chair's pane shows too.
        let (root, mut connection, session) = ring_session(
            "report-fresh-idle",
            Some("claude"),
            "ring = cp '{screen}.question' '{screen}'\nscreen = cat '{screen}'",
            include_str!("../../../tests/fixtures/screens/claude-idle.txt"),
        );
        std::fs::write(
            root.join("screen.question"),
            include_str!("../../../tests/fixtures/screens/claude-question.txt"),
        )
        .unwrap();
        swarm::store::set_pane(&connection, &session, ORCHESTRATOR, "%1").unwrap();
        swarm::store::set_chair(&connection, &session, Some(("claude", "chair-id"))).unwrap();
        let ask = swarm::store::send_message(
            &mut connection,
            &root,
            &session,
            ORCHESTRATOR,
            CODER,
            &Kind::Ask,
            "task",
        )
        .unwrap();
        let follow_up = swarm::store::send_message(
            &mut connection,
            &root,
            &session,
            ORCHESTRATOR,
            CODER,
            &Kind::Ask,
            "more",
        )
        .unwrap();
        connection
            .execute(
                "UPDATE message SET delivery = 'hook', rings = 1, rung_at = unixepoch() - 30,
                                    seen_at = unixepoch() - 20
                 WHERE seq = ?1",
                [ask],
            )
            .unwrap();
        connection
            .execute(
                "UPDATE message SET created_at = unixepoch() - 61, rung_at = unixepoch() - 61,
                                    rings = 1
                 WHERE seq = ?1",
                [follow_up],
            )
            .unwrap();
        let now = unix_now().unwrap();
        swarm::store::set_state(
            &connection,
            &session,
            CODER,
            &AgentState::DONE,
            Source::Hook,
            now,
        )
        .unwrap();
        let adapter = swarm::adapter::load(&root, "fake").unwrap();

        session_listing(
            &mut connection,
            &root,
            &session,
            &adapter,
            AgentListing::ForSwitch,
        )
        .unwrap();
        assert!(
            swarm::store::rering_due(&connection, &session, CODER, RERING_UNSEEN_AFTER_SECS)
                .unwrap()
        );
        assert_eq!(delivery_of(&connection, &session, follow_up), None);
        assert!(chair_mail(&connection, &session).is_empty());

        list_agents(&mut connection, &root, &session, &adapter).unwrap();
        assert!(
            chair_mail(&connection, &session).is_empty(),
            "{:?}",
            chair_mail(&connection, &session)
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn session_archived_listing_keeps_active_rows_and_limits_archives_in_archive_order() {
        let (home, connection, first_active) = stop_fixture("archive-limit", None);
        let second_active =
            swarm::store::create_session(&connection, TalkMode::Lane, &home, None, None).unwrap();
        let mut archived_ids = Vec::new();
        for index in 0..55 {
            let id = swarm::store::create_session(&connection, TalkMode::Lane, &home, None, None)
                .unwrap();
            connection
                .execute(
                    "UPDATE session SET archived_at = ?1, created_at = ?2 WHERE id = ?3",
                    (10000 + index, 20000 - index, &id),
                )
                .unwrap();
            archived_ids.push(id);
        }
        let all = session_command(&home, &["sessions", "--json", "--archived"]);
        assert!(
            all.status.success(),
            "{}",
            String::from_utf8_lossy(&all.stderr)
        );
        let all: serde_json::Value = serde_json::from_slice(&all.stdout).unwrap();
        let rows = all["sessions"].as_array().unwrap();
        assert_eq!(rows.len(), 52);
        assert!(rows[..2].iter().all(|row| row.get("archivedAt").is_none()));
        assert!(rows[..2].iter().any(|row| row["id"] == first_active));
        assert!(rows[..2].iter().any(|row| row["id"] == second_active));
        for (row, id) in rows[2..].iter().zip(archived_ids[5..].iter().rev()) {
            assert_eq!(row["id"], *id);
        }
        assert_eq!(rows[2]["archivedAt"], 10054);
        assert_eq!(rows.last().unwrap()["archivedAt"], 10005);
        drop(connection);
        std::fs::remove_dir_all(home).unwrap();
    }

    #[test]
    fn launch_fields_survive_a_fresh_connection_and_listing() {
        let root = std::env::temp_dir().join(format!("swarm-runner-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let db = root.join("bus.sqlite");
        let connection = swarm::store::open(&db).unwrap();
        let session = swarm::store::create_session(
            &connection,
            TalkMode::Lane,
            std::path::Path::new("/test"),
            None,
            None,
        )
        .unwrap();
        let adapter = swarm::adapter::parse("fake", "self = true\nspawn = printf '%s' '%2'\nring = true\nlist = true\nclose = true\ncapture = true\n").unwrap();
        let runner = swarm::config::Runner {
            provider: Provider::Codex,
            model: "gpt-6".into(),
            effort: "high".into(),
            sandbox: None,
            approval: None,
            permission: None,
        };
        register_spawned_pane(
            &connection,
            &adapter,
            &session,
            CODER,
            "code.complex",
            Some(Provider::Codex),
            &[],
            Some(swarm::store::LaunchMetadata {
                runner: &runner,
                account: Some("work"),
                cli_default_model: false,
            }),
            || Ok(None),
        )
        .unwrap();
        let profile: String = connection
            .query_row("SELECT profile FROM agent WHERE id = ?1", [CODER], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(profile, "code.complex");
        drop(connection);
        let mut fresh = swarm::store::open(&db).unwrap();
        let output =
            serde_json::to_value(list_agents(&mut fresh, &root, &session, &adapter).unwrap())
                .unwrap();
        let agent = &output["agents"][0];
        assert_eq!(agent["profile"], "code.complex");
        assert_eq!(agent["runner"], "codex/gpt-6/high");
        assert_eq!(agent["model"], "gpt-6");
        assert_eq!(agent["effort"], "high");
        assert_eq!(agent["account"], "work");
        assert!(agent.get("costUsd").is_none());
        assert!(agent.get("tokens").is_none());
    }

    #[test]
    fn all_agent_listings_processes_live_sessions_before_dead_sessions() {
        let root =
            std::env::temp_dir().join(format!("swarm-live-before-dead-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(root.join("adapters")).unwrap();

        let idle = root.join("idle");
        std::fs::write(
            &idle,
            include_str!("../../../tests/fixtures/screens/claude-idle.txt"),
        )
        .unwrap();
        let idle_path = swarm::adapter::shell_line(&[idle.to_string_lossy().into_owned()]);
        std::fs::write(
            root.join("adapters/fake.conf"),
            format!(
                "self = true\nspawn = true\nring = true\nlist = printf '%%live'\nclose = true\ncapture = true\n\
                 screen = cat {idle_path}\n"
            ),
        )
        .unwrap();

        let mut connection = swarm::store::open(&root.join("swarm.db")).unwrap();
        // Create an older live session first, then newer dead sessions. `store::sessions`
        // lists newest first, so without live-first ordering dead sessions run ahead of it.
        let live_session =
            swarm::store::create_session(&connection, TalkMode::Lane, &root, None, Some("fake"))
                .unwrap();
        swarm::store::add_agent(&connection, &live_session, CODER, "code").unwrap();
        swarm::store::set_pane(&connection, &live_session, CODER, "%live").unwrap();
        swarm::store::set_provider(&connection, &live_session, CODER, Provider::Claude).unwrap();

        swarm::store::set_state(
            &connection,
            &live_session,
            CODER,
            &AgentState::waiting(Some(WaitKind::Permission)),
            Source::Hook,
            0,
        )
        .unwrap();
        connection
            .execute(
                "UPDATE session SET created_at = 100 WHERE id = ?1",
                [&live_session],
            )
            .unwrap();

        let mut dead_sessions = Vec::new();
        for i in 0..5 {
            let dead = swarm::store::create_session(
                &connection,
                TalkMode::Lane,
                &root,
                None,
                Some("fake"),
            )
            .unwrap();

            swarm::store::add_agent(&connection, &dead, CODER, "code").unwrap();
            swarm::store::set_pane(&connection, &dead, CODER, &format!("%dead-{i}")).unwrap();
            connection
                .execute(
                    "UPDATE session SET created_at = ?1 WHERE id = ?2",
                    (200 + i, &dead),
                )
                .unwrap();
            dead_sessions.push(dead);
        }

        // Dead sessions read no screen. Mark their rows when the live screen state is saved,
        // so their returned snapshots show whether they were processed after the live session.
        connection
            .execute_batch(
                "CREATE TEMP TRIGGER live_screen_saved AFTER UPDATE OF state ON agent
                 WHEN NEW.pane_id = '%live' AND NEW.state_source = 'screen'
                 BEGIN
                     UPDATE agent SET profile = 'after-live' WHERE session_id != NEW.session_id;
                 END;",
            )
            .unwrap();

        let listings = all_agent_listings_kept(
            &mut connection,
            &root,
            std::time::Duration::from_secs(30),
            &mut ListingCache::default(),
        )
        .unwrap();

        assert_eq!(listings[&live_session].agents[0].alive, Some(true));
        for dead in &dead_sessions {
            let agent = &listings[dead].agents[0];
            assert_eq!(agent.alive, Some(false));
            assert_eq!(agent.profile.as_deref(), Some("after-live"));
        }
        std::fs::remove_dir_all(root).unwrap();
    }
}
