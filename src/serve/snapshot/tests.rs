//! Tests for server snapshot.

use super::*;
use crate::serve::test_support::*;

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
    assert_eq!(snapshot["archive_window_full"], false);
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

#[test]
fn the_refresh_stores_and_clears_the_chair_logs_snapshots_found() {
    let fixture = Fixture::new();
    let connection = swarm::store::open(&fixture.app.root.join("swarm.db")).unwrap();
    connection
        .execute("UPDATE session SET chair_log = NULL", [])
        .unwrap();
    let stored = || {
        connection
            .query_row("SELECT chair_log FROM session", [], |row| {
                row.get::<_, Option<String>>(0)
            })
            .unwrap()
    };

    let chair = ("claude".to_owned(), "synthetic".to_owned());
    let found = (chair, "/logs/found.jsonl".to_owned());
    let session = fixture.session.clone();
    fixture
        .app
        .found_chair_logs
        .lock()
        .unwrap()
        .insert(session, found);
    store_found_chair_logs(&fixture.app);
    assert_eq!(stored().as_deref(), Some("/logs/found.jsonl"));
    assert!(fixture.app.found_chair_logs.lock().unwrap().is_empty());
}
