//! Tests for coordinator agent snapshots.

include!("../../../tests/serve/legacy_body.rs");

use super::*;
use crate::all_agent_listings;
use crate::serve::test_support::Fixture;

#[test]
fn a_missing_listing_keeps_the_last_live_prompt_until_a_new_listing() {
    let fixture = Fixture::new();
    let root = &fixture.app.root;
    std::fs::create_dir_all(root.join("adapters")).unwrap();
    let screen = swarm::adapter::shell_line(&[fixture.dir.join("screen").display().to_string()]);
    std::fs::write(
        fixture.dir.join("screen"),
        include_str!("../../../tests/fixtures/screens/claude-question.txt"),
    )
    .unwrap();
    let adapter = |list| {
        std::fs::write(
            root.join("adapters/fake.conf"),
            format!(
                "self = true\nspawn = true\nring = true\nlist = {list}\nclose = true\ncapture = true\nscreen = cat {screen}\n"
            ),
        )
        .unwrap();
    };
    adapter("printf pane");
    let mut connection = swarm::store::open(&root.join("swarm.db")).unwrap();
    connection
        .execute(
            "UPDATE session SET adapter = 'fake' WHERE id = ?1",
            [&fixture.session],
        )
        .unwrap();
    swarm::store::set_pane(&connection, &fixture.session, "worker", "pane").unwrap();
    swarm::store::set_provider(
        &connection,
        &fixture.session,
        "worker",
        swarm::providers::Provider::Claude,
    )
    .unwrap();
    let state_at = discovery::now();
    swarm::store::set_state(
        &connection,
        &fixture.session,
        "worker",
        &swarm::agent_state::AgentState::Working,
        swarm::agent_state::Source::Hook,
        state_at,
    )
    .unwrap();
    let mut previous = BTreeMap::new();
    let listings = all_agent_listings(&mut connection, root, Duration::from_secs(30)).unwrap();
    let first = agent_snapshot(&connection, &listings, &mut previous);
    assert_eq!(first[&fixture.session][0]["alive"], true);
    assert_eq!(first[&fixture.session][0]["state"], "working");
    assert_eq!(first[&fixture.session][0]["state_at_s"], state_at);
    assert_eq!(
        first[&fixture.session][0]["prompt"]["question"],
        "☐ Color\nWhich color do you prefer?"
    );

    let listings = all_agent_listings(&mut connection, root, Duration::ZERO).unwrap();
    assert!(!listings.contains_key(&fixture.session));
    let failed = agent_snapshot(&connection, &listings, &mut previous);
    assert_eq!(failed[&fixture.session][0]["alive"], true);
    assert_eq!(failed, first);

    adapter("true");
    let listings = all_agent_listings(&mut connection, root, Duration::from_secs(30)).unwrap();
    let recovered = agent_snapshot(&connection, &listings, &mut previous);
    assert_eq!(recovered[&fixture.session][0]["alive"], false);
    assert!(recovered[&fixture.session][0]["prompt"].is_null());
    let failed_again = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    assert_eq!(failed_again, recovered);
}

#[test]
fn a_pi_listing_carries_its_screen_queue_and_a_missing_listing_keeps_it() {
    let fixture = Fixture::new();
    let root = &fixture.app.root;
    std::fs::create_dir_all(root.join("adapters")).unwrap();
    let screen = swarm::adapter::shell_line(&[fixture.dir.join("screen").display().to_string()]);
    std::fs::write(
        fixture.dir.join("screen"),
        include_str!("../../../tests/fixtures/screens/pi-queued.txt"),
    )
    .unwrap();
    std::fs::write(
        root.join("adapters/fake.conf"),
        format!(
            "self = true\nspawn = true\nring = true\nlist = printf pane\nclose = true\ncapture = true\nscreen = cat {screen}\n"
        ),
    )
    .unwrap();
    let mut connection = swarm::store::open(&root.join("swarm.db")).unwrap();
    connection
        .execute(
            "UPDATE session SET adapter = 'fake' WHERE id = ?1",
            [&fixture.session],
        )
        .unwrap();
    swarm::store::set_pane(&connection, &fixture.session, "worker", "pane").unwrap();
    swarm::store::set_provider(
        &connection,
        &fixture.session,
        "worker",
        swarm::providers::Provider::Pi,
    )
    .unwrap();
    let mut previous = BTreeMap::new();
    let listings = all_agent_listings(&mut connection, root, Duration::from_secs(30)).unwrap();
    let first = agent_snapshot(&connection, &listings, &mut previous);
    let queue = &first[&fixture.session][0]["queue"];
    assert_eq!(queue.as_array().unwrap().len(), 2);
    assert_eq!(queue[0]["mode"], "steering");
    assert_eq!(queue[0]["text"], "first queued note");

    let failed = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    assert_eq!(failed[&fixture.session][0]["queue"], *queue);

    // A new hook state means pi moved on, maybe took the queue, so the old queue goes.
    swarm::store::set_state(
        &connection,
        &fixture.session,
        "worker",
        &swarm::agent_state::AgentState::DONE,
        swarm::agent_state::Source::Hook,
        discovery::now() + 1,
    )
    .unwrap();
    let moved = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    assert!(moved[&fixture.session][0]["queue"].is_null());
}

#[test]
fn a_queued_message_carries_its_display_and_a_missing_listing_keeps_it() {
    let fixture = Fixture::new();
    let root = &fixture.app.root;
    std::fs::create_dir_all(root.join("adapters")).unwrap();
    let screen = swarm::adapter::shell_line(&[fixture.dir.join("screen").display().to_string()]);
    // The pi screen with its first queue line written as Markdown.
    std::fs::write(
        fixture.dir.join("screen"),
        include_str!("../../../tests/fixtures/screens/pi-queued.txt")
            .replace("Steering: first queued note", "Steering: **b**"),
    )
    .unwrap();
    std::fs::write(
        root.join("adapters/fake.conf"),
        format!(
            "self = true\nspawn = true\nring = true\nlist = printf pane\nclose = true\ncapture = true\nscreen = cat {screen}\n"
        ),
    )
    .unwrap();
    let mut connection = swarm::store::open(&root.join("swarm.db")).unwrap();
    connection
        .execute(
            "UPDATE session SET adapter = 'fake' WHERE id = ?1",
            [&fixture.session],
        )
        .unwrap();
    swarm::store::set_pane(&connection, &fixture.session, "worker", "pane").unwrap();
    swarm::store::set_provider(
        &connection,
        &fixture.session,
        "worker",
        swarm::providers::Provider::Pi,
    )
    .unwrap();
    let mut previous = BTreeMap::new();
    let listings = all_agent_listings(&mut connection, root, Duration::from_secs(30)).unwrap();
    let first = agent_snapshot(&connection, &listings, &mut previous);
    let kept = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    let display = swarm::view::transcript::markdown::display::display_with_breaks("**b**").unwrap();
    let expected = serde_json::to_value(display).unwrap();
    let shown = |snapshot: &Value| snapshot[&fixture.session][0]["queue"][0]["display"].clone();
    assert_eq!([shown(&first), shown(&kept)], [expected.clone(), expected]);
    // S8C-QUEUE-V2: HAND values from the named private pi screen fixture.
    let queue = json!([
        {"mode":"steering","text":"**b**","id":"queue-0","detail":"Steering","images":[],
         "display":{"blocks":[{"type":"paragraph","value":[{"type":"strong","value":[{"type":"text","value":"b"}]}]}]}},
        {"mode":"steering","text":"second queued note that is quite long so that it will need to be cut by the truncated...","id":"queue-1","detail":"Steering","images":[],
         "display":{"blocks":[{"type":"paragraph","value":[{"type":"text","value":"second queued note that is quite long so that it will need to be cut by the truncated..."}]}]}}
    ]);
    let actual = without_body(
        json!({"first":first[&fixture.session][0]["queue"],"kept":kept[&fixture.session][0]["queue"]}),
    );
    assert_eq!(actual, json!({"first":queue,"kept":queue}));
}

#[test]
fn a_session_without_a_good_listing_keeps_reading_stored_agents() {
    let fixture = Fixture::new();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    let mut previous = BTreeMap::new();
    let first = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    assert_eq!(first[&fixture.session].as_array().unwrap().len(), 1);
    assert!(first[&fixture.session][0]["alive"].is_null());
    assert!(first[&fixture.session][0]["prompt"].is_null());

    swarm::store::add_agent(&connection, &fixture.session, "new-worker", "code").unwrap();
    let next = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    assert_eq!(next[&fixture.session].as_array().unwrap().len(), 2);
    assert!(previous.is_empty());
}

fn cached_waiting_worker() -> (Fixture, rusqlite::Connection, BTreeMap<String, Value>) {
    let fixture = Fixture::new();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    swarm::store::set_pane(&connection, &fixture.session, "worker", "pane").unwrap();
    swarm::store::set_state(
        &connection,
        &fixture.session,
        "worker",
        &swarm::agent_state::AgentState::Waiting {
            kind: None,
            detail: Some("Choose".to_owned()),
        },
        swarm::agent_state::Source::Hook,
        100,
    )
    .unwrap();
    let mut rows = stored_agents(&connection, &fixture.session).unwrap();
    rows[0]["alive"] = json!(true);
    rows[0]["prompt"] = json!({"question":"Choose", "id":"old-prompt"});
    let previous = BTreeMap::from([(fixture.session.clone(), rows)]);
    (fixture, connection, previous)
}

#[test]
fn missed_listings_still_show_and_clear_an_answerable_swarm_question() {
    let (fixture, connection, mut previous) = cached_waiting_worker();
    let root = &fixture.app.root;
    let session = &fixture.session;
    let listings = BTreeMap::new();
    let mut rows = agent_snapshot(&connection, &listings, &mut previous);
    let questions = swarm::question::parse_questions_args(&json!({
        "questions": [{"question": "Which branch?"}]
    }))
    .unwrap();
    let id = swarm::question::add_request(root, session, "worker", std::process::id(), questions)
        .unwrap();

    refresh_unlisted_questions(root, &listings, &mut rows);
    let prompt = &rows[session][0]["prompt"];
    assert_eq!(prompt["question"], "Which branch?");
    assert_eq!(prompt["id"], format!("q:{id}"));

    swarm::question::answer_single_text(root, session, "worker", &id, "main").unwrap();
    refresh_unlisted_questions(root, &listings, &mut rows);
    assert!(rows[session][0]["prompt"].is_null());
}

#[test]
fn a_missed_listing_shows_new_agents_and_drops_removed_agents() {
    let (fixture, connection, mut previous) = cached_waiting_worker();
    swarm::store::add_agent(&connection, &fixture.session, "new-worker", "code").unwrap();
    let snapshot = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    let rows = snapshot[&fixture.session].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    let new = rows.iter().find(|row| row["id"] == "new-worker").unwrap();
    assert!(new["alive"].is_null());
    assert!(new["prompt"].is_null());
    connection
        .execute(
            "DELETE FROM agent WHERE session_id = ?1 AND id = 'worker'",
            [&fixture.session],
        )
        .unwrap();
    let snapshot = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    assert_eq!(snapshot[&fixture.session].as_array().unwrap().len(), 1);
    assert_eq!(snapshot[&fixture.session][0]["id"], "new-worker");
}

#[test]
fn a_missed_listing_keeps_hook_changes_and_drops_the_old_prompt() {
    let (fixture, connection, mut previous) = cached_waiting_worker();
    swarm::store::set_state(
        &connection,
        &fixture.session,
        "worker",
        &swarm::agent_state::AgentState::Waiting {
            kind: Some(swarm::agent_state::WaitKind::Permission),
            detail: Some("New detail".to_owned()),
        },
        swarm::agent_state::Source::Hook,
        200,
    )
    .unwrap();
    let snapshot = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    let row = &snapshot[&fixture.session][0];
    assert_eq!(row["state_detail"], "New detail");
    assert_eq!(row["state_kind"], "permission");
    assert_eq!(row["state_at_s"], 200);
    assert_eq!(row["alive"], true);
    assert!(row["prompt"].is_null());
}

fn set_worker_states(connection: &rusqlite::Connection, session: &str, states: &[(&str, i64)]) {
    for &(state, at) in states {
        swarm::store::set_state(
            connection,
            session,
            "worker",
            &swarm::agent_state::AgentState::from_sql(state, None, None).unwrap(),
            swarm::agent_state::Source::Hook,
            at,
        )
        .unwrap();
    }
}

#[test]
fn answering_a_block_keeps_the_web_turn_start() {
    let fixture = Fixture::new();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    let mut previous = BTreeMap::new();

    set_worker_states(
        &connection,
        &fixture.session,
        &[("working", 100), ("blocked", 200), ("working", 300)],
    );

    let snapshot = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    let row = &snapshot[&fixture.session][0];
    assert_eq!(row["state_at_s"], 300);
    assert_eq!(row["turn_start_time_s"], 100);
}

#[test]
fn a_question_after_a_finished_turn_starts_the_next_web_clock() {
    let fixture = Fixture::new();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    let mut previous = BTreeMap::new();

    set_worker_states(
        &connection,
        &fixture.session,
        &[
            ("working", 100),
            ("done", 200),
            ("blocked", 300),
            ("working", 400),
        ],
    );

    let snapshot = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    let row = &snapshot[&fixture.session][0];
    assert_eq!(row["turn_start_time_s"], 300);
}

#[test]
fn a_degraded_listing_drops_cached_observations_after_every_pane_is_cleared() {
    let (fixture, mut connection, mut previous) = cached_waiting_worker();
    swarm::store::clear_pane(&connection, &fixture.session, "worker").unwrap();
    let adapter = swarm::adapter::parse(
        "fake",
        "self = true\nspawn = true\nring = true\nlist = true\nclose = true\ncapture = true\n",
    )
    .unwrap();
    let listing = crate::cli::list_agents_from(
        &mut connection,
        &fixture.app.root,
        &fixture.session,
        &adapter,
        Some(String::new()),
        &mut Default::default(),
    )
    .unwrap();
    assert!(listing.agents.iter().all(|agent| agent.alive.is_none()));
    let listings = BTreeMap::from([(fixture.session.clone(), listing)]);
    let snapshot = agent_snapshot(&connection, &listings, &mut previous);
    let stored = stored_agents(&connection, &fixture.session).unwrap();
    assert_eq!(snapshot[&fixture.session][0]["alive"], stored[0]["alive"]);
    assert!(snapshot[&fixture.session][0]["prompt"].is_null());
}

#[test]
fn a_missed_listing_drops_cached_observations_for_a_replaced_pane() {
    let (fixture, connection, mut previous) = cached_waiting_worker();
    swarm::store::set_pane(&connection, &fixture.session, "worker", "new-pane").unwrap();
    let snapshot = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    assert_eq!(snapshot[&fixture.session][0]["pane"], "new-pane");
    assert!(snapshot[&fixture.session][0]["alive"].is_null());
    assert!(snapshot[&fixture.session][0]["prompt"].is_null());
}

#[test]
fn a_missed_listing_keeps_the_resolved_state_when_the_stored_timestamp_is_unchanged() {
    let (fixture, connection, mut previous) = cached_waiting_worker();
    swarm::store::set_state(
        &connection,
        &fixture.session,
        "worker",
        &swarm::agent_state::AgentState::Working,
        swarm::agent_state::Source::Hook,
        100,
    )
    .unwrap();
    let stored = stored_agents(&connection, &fixture.session).unwrap();
    assert_eq!(stored[0]["state"], "working");
    assert_eq!(stored[0]["state_at_s"], 100);
    assert_eq!(previous[&fixture.session][0]["state"], "blocked");
    assert_eq!(previous[&fixture.session][0]["state_at_s"], 100);
    let snapshot = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    assert_eq!(snapshot[&fixture.session][0]["state"], "blocked");
    assert_eq!(snapshot[&fixture.session][0]["prompt"]["id"], "old-prompt");
    assert_eq!(snapshot[&fixture.session][0]["alive"], true);
}

#[test]
fn a_degraded_listing_keeps_the_last_good_prompt_and_cache() {
    let (fixture, mut connection, mut previous) = cached_waiting_worker();
    let adapter = swarm::adapter::parse(
        "fake",
        "self = true\nspawn = true\nring = true\nlist = false\nclose = true\ncapture = true\n",
    )
    .unwrap();
    let listing = crate::cli::list_agents_from(
        &mut connection,
        &fixture.app.root,
        &fixture.session,
        &adapter,
        None,
        &mut Default::default(),
    )
    .unwrap();
    assert!(listing.agents.iter().all(|agent| agent.alive.is_none()));
    let listings = BTreeMap::from([(fixture.session.clone(), listing)]);
    let good = previous.clone();
    let snapshot = agent_snapshot(&connection, &listings, &mut previous);
    assert_eq!(snapshot[&fixture.session][0]["prompt"]["id"], "old-prompt");
    assert_eq!(snapshot[&fixture.session][0]["alive"], true);
    assert_eq!(previous, good);
}

#[test]
fn an_answered_stored_state_drops_a_cached_prompt() {
    let (fixture, connection, mut previous) = cached_waiting_worker();
    swarm::store::set_state(
        &connection,
        &fixture.session,
        "worker",
        &swarm::agent_state::AgentState::Working,
        swarm::agent_state::Source::Hook,
        200,
    )
    .unwrap();
    let snapshot = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    assert_eq!(snapshot[&fixture.session][0]["state"], "working");
    assert!(snapshot[&fixture.session][0]["prompt"].is_null());
    assert_eq!(snapshot[&fixture.session][0]["alive"], true);
}

#[test]
fn a_session_no_longer_listed_by_the_store_drops_its_cached_rows() {
    let (fixture, mut connection, mut previous) = cached_waiting_worker();
    swarm::store::set_sessions_archived(
        &mut connection,
        std::slice::from_ref(&fixture.session),
        true,
    )
    .unwrap();
    let snapshot = agent_snapshot(&connection, &BTreeMap::new(), &mut previous);
    assert!(snapshot.get(&fixture.session).is_none());
    assert!(previous.is_empty());
}
