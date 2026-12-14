use super::*;

fn ask(fixture: &Fixture) -> String {
    let questions = swarm::question::parse_questions_args(&json!({
        "questions": [{"question": "Which branch?"}]
    }))
    .unwrap();
    let db = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    swarm::question::add_request(
        &db,
        &fixture.app.root,
        &fixture.session,
        "worker",
        Some("pane".into()),
        questions,
    )
    .unwrap()
    .id
}

#[test]
fn missed_listing_shows_a_live_question_despite_a_cached_closed_pane() {
    let (fixture, connection, mut previous) = cached_waiting_worker();
    let root = &fixture.app.root;
    let session = &fixture.session;
    let listings = BTreeMap::new();
    let old = &mut previous.get_mut(session).unwrap()[0];
    old["alive"] = json!(false);
    old["state_at_s"] = json!(99);
    let id = ask(&fixture);

    let rows = coordinator_snapshot(root, &connection, &listings, &mut previous);
    let worker = &rows[session][0];
    assert!(worker["alive"].is_null());
    assert_eq!(worker["state"], "blocked");
    assert_eq!(worker["state_kind"], "question");
    assert_eq!(worker["prompt"]["question"], "Which branch?");
    assert_eq!(worker["prompt"]["id"], format!("q:{id}"));

    previous.insert(session.clone(), rows[session].clone());
    swarm::question::answer_single_text(&connection, root, session, "worker", &id, "main").unwrap();
    let next = coordinator_snapshot(root, &connection, &listings, &mut previous);
    assert!(next[session][0]["prompt"].is_null());
}

#[test]
fn degraded_listing_keeps_native_dialogs_and_uses_its_own_question_read() {
    let (fixture, mut connection, mut previous) = cached_waiting_worker();
    let root = &fixture.app.root;
    let session = &fixture.session;
    let adapter = swarm::adapter::parse(
        "fake",
        "self = true\nspawn = true\nring = true\nlist = false\nclose = true\ncapture = true\n",
    )
    .unwrap();
    let mut list = |panes| {
        let listing = crate::cli::list_agents_from(
            &mut connection,
            root,
            session,
            &adapter,
            panes,
            &mut Default::default(),
        )
        .unwrap();
        BTreeMap::from([(session.clone(), listing)])
    };

    let before = list(None);
    let id = ask(&fixture);
    let during = list(None);
    let closed = list(Some(String::new()));

    let rows = coordinator_snapshot(root, &connection, &before, &mut previous);
    assert_eq!(rows[session][0]["prompt"]["id"], "old-prompt");
    let rows = coordinator_snapshot(root, &connection, &during, &mut previous);
    assert_eq!(rows[session][0]["prompt"]["id"], format!("q:{id}"));
    let rows = coordinator_snapshot(root, &connection, &closed, &mut previous);
    assert_eq!(rows[session][0]["alive"], false);
    assert!(rows[session][0]["prompt"].is_null());
}
