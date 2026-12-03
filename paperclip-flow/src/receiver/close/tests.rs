use super::*;
use crate::receiver::{Source, test_support::TempDir};
use std::fs;
use std::{sync::mpsc, thread, time::Duration};

#[test]
fn close_cannot_wait_past_the_delivery_deadline_for_needs_you() {
    let dir = TempDir::new();
    let runs = runfile::dir(dir.path());
    fs::create_dir(&runs).unwrap();
    let run = include_str!("../../../tests/fixtures/state/runs/run-working.json");
    let mut run: Value = serde_json::from_str(run).unwrap();
    run["issue_id"] = Value::String("paperclip-issue".into());
    fs::write(runs.join("run-working.json"), run.to_string()).unwrap();

    let held = lock::exclusive(
        &dir.path().join("needs-you.lock"),
        std::time::Instant::now() + Duration::from_millis(50),
    )
    .unwrap();
    let (finished, done) = mpsc::channel();
    let owner = thread::spawn(move || {
        let _ = done.recv_timeout(Duration::from_millis(400));
        drop(held);
    });

    let mut event = Event::new(Source::Linear, Some("close".into()), 0);
    event.action = Some(Action::Closed);
    let deadline = Instant::now() + Duration::from_millis(50);
    let result = note(dir.path(), "paperclip-issue", &event, deadline);
    let _ = finished.send(());
    owner.join().unwrap();

    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
    assert!(needs::list(dir.path()).unwrap().is_empty());
}
