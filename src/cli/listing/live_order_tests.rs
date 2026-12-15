//! Check that inactive sessions cannot delay a live listing.

use super::*;
use crate::cli::test_support::*;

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
        let dead =
            swarm::store::create_session(&connection, TalkMode::Lane, &root, None, Some("fake"))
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
