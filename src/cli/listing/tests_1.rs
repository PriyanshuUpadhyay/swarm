//! Tests for CLI listing.

use super::*;

mod cases {
    use super::*;
    use crate::cli::test_support::*;

    #[test]
    fn batch_lists_the_panes_of_one_adapter_once() {
        let root =
            std::env::temp_dir().join(format!("swarm-batch-list-once-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(root.join("adapters")).unwrap();
        let calls = root.join("calls");
        let calls_path = swarm::adapter::shell_line(&[calls.to_string_lossy().into_owned()]);
        std::fs::write(root.join("adapters/fake.conf"), format!(
            "self = true\nspawn = true\nring = true\nlist = echo >> {calls_path}; printf pane\nclose = true\ncapture = true\nscreen = true\n"
        )).unwrap();
        let mut connection = swarm::store::open(&root.join("swarm.db")).unwrap();
        let mut ids = Vec::new();
        for _ in 0..3 {
            let session = swarm::store::create_session(
                &connection,
                TalkMode::Lane,
                &root,
                None,
                Some("fake"),
            )
            .unwrap();
            swarm::store::add_agent(&connection, &session, CODER, "code").unwrap();
            swarm::store::set_pane(&connection, &session, CODER, "pane").unwrap();
            ids.push(session);
        }
        let listings =
            all_agent_listings(&mut connection, &root, std::time::Duration::from_secs(120))
                .unwrap();
        assert_eq!(std::fs::read_to_string(&calls).unwrap().lines().count(), 1);
        for id in &ids {
            assert_eq!(listings[id].agents.len(), 1);
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_app_listing_skips_a_session_whose_agents_have_no_pane() {
        let root =
            std::env::temp_dir().join(format!("swarm-skip-paneless-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(root.join("adapters")).unwrap();
        std::fs::write(
            root.join("adapters/fake.conf"),
            "self = true\nspawn = true\nring = true\nlist = printf pane\nclose = true\ncapture = true\nscreen = true\n",
        )
        .unwrap();
        let mut connection = swarm::store::open(&root.join("swarm.db")).unwrap();
        let mut session = || {
            let id = swarm::store::create_session(
                &connection,
                TalkMode::Lane,
                &root,
                None,
                Some("fake"),
            )
            .unwrap();
            swarm::store::add_agent(&connection, &id, CODER, "code").unwrap();
            id
        };
        let (live, ended) = (session(), session());
        swarm::store::set_pane(&connection, &live, CODER, "pane").unwrap();
        let budget = std::time::Duration::from_secs(120);
        let kept =
            all_agent_listings_kept(&mut connection, &root, budget, &mut ListingCache::default())
                .unwrap();
        assert!(kept.contains_key(&live));
        assert!(!kept.contains_key(&ended));
        // `swarm agents --all` still lists every session.
        let all = all_agent_listings(&mut connection, &root, budget).unwrap();
        assert!(all.contains_key(&ended));
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_listing_hides_the_kind_when_the_wait_is_stale() {
        let (root, mut connection, session) = ring_session(
            "listing-stale-kind",
            Some("claude"),
            "ring = true\nscreen = true",
            "",
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        swarm::store::set_state(
            &connection,
            &session,
            CODER,
            &AgentState::waiting(Some(WaitKind::Permission)),
            Source::Hook,
            now - 50,
        )
        .unwrap();
        let adapter = swarm::adapter::load(&root, "fake").unwrap();
        let output =
            serde_json::to_value(list_agents(&mut connection, &root, &session, &adapter).unwrap())
                .unwrap();
        let coder = output["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["id"] == CODER)
            .unwrap();
        assert!(coder["state"].is_null());
        assert!(coder["state_kind"].is_null());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_listing_clears_the_kind_when_an_idle_screen_ends_the_wait() {
        let (root, mut connection, session) = ring_session(
            "listing-idle-kind",
            Some("claude"),
            "ring = true\nscreen = cat '{screen}'",
            include_str!("../../../tests/fixtures/screens/claude-idle.txt"),
        );
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        swarm::store::set_state(
            &connection,
            &session,
            CODER,
            &AgentState::waiting(Some(WaitKind::Permission)),
            Source::Hook,
            now - 20,
        )
        .unwrap();
        let adapter = swarm::adapter::load(&root, "fake").unwrap();
        let output =
            serde_json::to_value(list_agents(&mut connection, &root, &session, &adapter).unwrap())
                .unwrap();
        let coder = output["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["id"] == CODER)
            .unwrap();
        assert_eq!(coder["state"], "done");
        assert!(coder["state_kind"].is_null());
        let coder = swarm::store::agents(&connection, &session)
            .unwrap()
            .into_iter()
            .find(|row| row.id == CODER)
            .unwrap();
        assert_eq!(coder.state.as_ref().map(AgentState::as_sql), Some("done"));
        assert_eq!(coder.state.as_ref().and_then(AgentState::kind), None);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_listing_uses_the_session_chair_provider_for_a_screen_gap() {
        let (root, mut connection, session) = ring_session(
            "listing-chair-gap",
            None,
            "ring = true\nscreen = cat '{screen}'",
            include_str!("../../../tests/fixtures/screens/codex-failed.txt"),
        );
        swarm::store::set_chair(&connection, &session, Some(("codex", "chair"))).unwrap();
        swarm::store::set_pane(&connection, &session, ORCHESTRATOR, "%1").unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        swarm::store::set_state(
            &connection,
            &session,
            ORCHESTRATOR,
            &AgentState::Working,
            Source::Hook,
            now - 20,
        )
        .unwrap();
        let adapter = swarm::adapter::load(&root, "fake").unwrap();
        let output =
            serde_json::to_value(list_agents(&mut connection, &root, &session, &adapter).unwrap())
                .unwrap();
        let chair = output["agents"]
            .as_array()
            .unwrap()
            .iter()
            .find(|agent| agent["id"] == ORCHESTRATOR)
            .unwrap();
        assert!(chair["provider"].is_null());
        assert_eq!(chair["state"], "error");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// The app drops the listing's stderr, so a listing leaves the chair's own lost ring to
    /// `swarm sweep`, whose line names it (ADR 0041).
    #[test]
    fn a_listing_leaves_the_chairs_lost_ring_to_the_sweep_line() {
        let (root, mut connection, session) = ring_session(
            "chair-lost-listing",
            Some("agy"),
            "ring = true",
            include_str!("../../../tests/fixtures/screens/agy-idle.txt"),
        );
        swarm::store::set_pane(&connection, &session, ORCHESTRATOR, "%1").unwrap();
        swarm::store::set_chair(&connection, &session, Some(("agy", "chair-id"))).unwrap();
        let summary = swarm::store::send_message(
            &mut connection,
            &root,
            &session,
            CODER,
            ORCHESTRATOR,
            &Kind::Summary,
            "done",
        )
        .unwrap();
        connection
            .execute(
                "UPDATE message SET created_at = unixepoch() - ?1, rung_at = unixepoch() - ?1,
                                    rings = ?2",
                (RING_TIMEOUT.as_secs() + 1, swarm::store::MAX_RINGS),
            )
            .unwrap();
        let adapter = swarm::adapter::load(&root, "fake").unwrap();

        list_agents(&mut connection, &root, &session, &adapter).unwrap();
        assert_eq!(delivery_of(&connection, &session, summary), None);
        assert_eq!(
            swept(&mut connection, &root, &adapter, &session),
            [format!("unconfirmed {ORCHESTRATOR} {summary}")]
        );
        assert_eq!(
            delivery_of(&connection, &session, summary).as_deref(),
            Some("unconfirmed")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A listing ring whose `ring` verb fails stores nothing, like any listing ring, so the
    /// chair's own lost ring still reaches the `swarm sweep` line (ADR 0041).
    #[test]
    fn a_listing_ring_that_fails_leaves_the_chairs_lost_ring_to_the_sweep_line() {
        let (root, mut connection, session) = ring_session(
            "chair-ring-fails",
            Some("claude"),
            "ring = false\nscreen = cat '{screen}'",
            include_str!("../../../tests/fixtures/screens/claude-idle.txt"),
        );
        swarm::store::set_pane(&connection, &session, ORCHESTRATOR, "%1").unwrap();
        swarm::store::set_provider(&connection, &session, ORCHESTRATOR, Provider::Claude).unwrap();
        let summary = swarm::store::send_message(
            &mut connection,
            &root,
            &session,
            CODER,
            ORCHESTRATOR,
            &Kind::Summary,
            "done",
        )
        .unwrap();
        connection
            .execute(
                "UPDATE message SET created_at = unixepoch() - 61, rung_at = unixepoch() - 61,
                                    rings = 1",
                [],
            )
            .unwrap();
        let adapter = swarm::adapter::load(&root, "fake").unwrap();

        list_agents(&mut connection, &root, &session, &adapter).unwrap();
        assert_eq!(delivery_of(&connection, &session, summary), None);

        // The failed ring's deadline passes.
        connection
            .execute(
                "UPDATE message SET rung_at = rung_at - ?1",
                [RING_TIMEOUT.as_secs() + 1],
            )
            .unwrap();
        assert_eq!(
            swept(&mut connection, &root, &adapter, &session),
            [format!("unconfirmed {ORCHESTRATOR} {summary}")]
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_agy_log_backed_question_shows_waiting_and_prompt_in_the_listing() {
        let screen = "\
  2. Fix M1 + m1 + m2 + m3 now; defer M2 deletion fix
  3. Write-in...

↑/↓ Navigate · enter Select · esc Skip
esc to cancel                           accept-edits · Gemini 4 Neon · high
";
        let (root, mut connection, session) = ring_session(
            "agy-log-prompt-listing",
            Some("agy"),
            "ring = true\nscreen = cat '{screen}'",
            screen,
        );
        let log = root.join("transcript_full.jsonl");
        let planner = serde_json::json!({
            "step_index": 7,
            "type": "PLANNER_RESPONSE",
            "status": "DONE",
            "source": "MODEL",
            "tool_calls": [{
                "name": "ask_question",
                "args": {
                    "questions": [{
                        "question": "Which review findings should we fix?",
                        "options": [
                            "(Recommended) Fix M1 + m1 + m2 now",
                            "Fix M1 + m1 + m2 + m3 now; defer M2 deletion fix"
                        ],
                        "is_multi_select": false
                    }]
                }
            }]
        });
        std::fs::write(&log, format!("{planner}\n")).unwrap();
        swarm::store::set_log(&connection, &session, CODER, &log).unwrap();
        let adapter = swarm::adapter::load(&root, "fake").unwrap();

        let listed = list_agents(&mut connection, &root, &session, &adapter).unwrap();
        let coder = listed.agents.iter().find(|a| a.id == CODER).unwrap();
        assert_eq!(coder.state, Some(AgentState::waiting(None)));
        assert_eq!(
            coder.prompt.as_ref().map(|p| p.question.as_str()),
            Some("Which review findings should we fix?")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
