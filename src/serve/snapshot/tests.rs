//! Tests for server snapshot.

use super::*;
use crate::serve::test_support::*;

#[tokio::test]
async fn snapshot_can_answer_a_saved_question_without_a_new_pane_listing() {
    use swarm::agent_state::{AgentState, Source, WaitKind};
    use swarm::providers::Provider;

    let fixture = Fixture::new();
    let app = &fixture.app;
    let session = &fixture.session;
    let connection = swarm::store::open(&app.root.join("swarm.db")).unwrap();
    swarm::store::set_pane(&connection, session, "worker", "pane").unwrap();
    swarm::store::set_provider(&connection, session, "worker", Provider::Pi).unwrap();
    let rows = stored_agents(&connection, session).unwrap();
    app.hub.lock().unwrap().agents = json!({session: rows});

    let questions = swarm::question::parse_questions_args(&json!({
        "questions": [{"question": "Which branch?"}]
    }))
    .unwrap();
    let id =
        swarm::question::add_request(&app.root, session, "worker", std::process::id(), questions)
            .unwrap();

    swarm::store::set_state(
        &connection,
        session,
        "worker",
        &AgentState::waiting(Some(WaitKind::Question)),
        Source::Host,
        discovery::now(),
    )
    .unwrap();

    let Json(first) = snapshot(State(app.clone())).await.unwrap();
    let prompt = &first["agents"][session][0]["prompt"];
    assert_eq!(prompt["question"], "Which branch?");
    assert_eq!(prompt["id"], format!("q:{id}"));

    app.hub.lock().unwrap().agents = first["agents"].clone();
    swarm::question::answer_single_text(&app.root, session, "worker", &id, "main").unwrap();
    let Json(next) = snapshot(State(app.clone())).await.unwrap();
    assert!(next["agents"][session][0]["prompt"].is_null());
}

#[tokio::test]
async fn snapshot_reads_real_synthetic_store_without_marking_notices() {
    let fixture = Fixture::new();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    swarm::store::add_notice(
        &connection,
        Some(&fixture.session),
        None,
        None,
        "synthetic",
        "notice",
    )
    .unwrap();
    let Json(snapshot) = snapshot(State(fixture.app.clone())).await.unwrap();
    assert_eq!(snapshot["sessions"][0]["id"], fixture.session);
    assert!(snapshot["sessions"][0]["project"].is_string());
    assert_eq!(
        snapshot["sessions"][0]["workspace"],
        env!("CARGO_MANIFEST_DIR")
    );
    let unmarked: i64 = connection
        .query_row(
            "SELECT count(*) FROM notice WHERE posted_at IS NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(unmarked, 1);
    assert_eq!(
        resolve_log(&fixture.app.root, &fixture.session, "missing")
            .err()
            .unwrap()
            .status,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        resolve_log(&fixture.app.root, &fixture.session, "worker")
            .err()
            .unwrap()
            .status,
        StatusCode::NOT_FOUND
    );
    connection
        .execute(
            "UPDATE session SET archived_at = unixepoch() WHERE id = ?1",
            [&fixture.session],
        )
        .unwrap();
    assert!(resolve_log(&fixture.app.root, &fixture.session, "chair").is_ok());
}
