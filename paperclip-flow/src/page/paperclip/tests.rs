use super::*;
use crate::test_support::TempDir;
use std::fs;

#[test]
fn snapshot_marks_a_blocked_lead_incomplete_with_two_children() {
    let state = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/state/tree");
    let clock = Clock {
        now_unix_secs: 1796150325,
        day_start_unix_secs: 1796108400,
    };

    let mut snapshot = super::super::snapshot(&state, clock);
    let tree: Value =
        serde_json::from_slice(&fs::read(state.join("paperclip.json")).unwrap()).unwrap();
    let cache = PaperclipCache::default();
    *cache.saved.lock().unwrap() = Saved {
        scope: settings(&state).ok().flatten(),
        trees: HashMap::from([("tree-lead".into(), tree)]),
        last_good: Some(clock.now_unix_secs),
        ..Saved::default()
    };

    cache.view(&state, &mut snapshot);

    assert_eq!(snapshot["config"]["tree_task_limit"], 12);
    assert_eq!(snapshot["needs"][0]["kind"], "tree_limit");
    let trees = snapshot["trees"].as_array().unwrap();
    assert_eq!(trees.len(), 1);
    let tree = &trees[0];
    assert_eq!(tree["lead_run_id"], "tree-lead-run");
    assert_eq!(
        tree["lead_result"],
        json!({"kind": "incomplete", "tasks": 2, "limit": 12, "reason": null})
    );
    assert_eq!(tree["children"][0]["run_id"], "tree-child-run");
    assert_eq!(
        tree["children"][1]["blocked_by"][0]["issue_id"],
        "tree-child"
    );
}

#[test]
fn bad_local_setup_does_not_claim_paperclip_refused() {
    let scratch = TempDir::new();
    let state = scratch.path();
    // A file with `project_id` but no other key; one with no `project_id` is setup in progress.
    fs::write(state.join("config.json"), r#"{"project_id":"p"}"#).unwrap();
    let clock = Clock {
        now_unix_secs: 100,
        day_start_unix_secs: 0,
    };
    let mut snapshot = super::super::snapshot(state, clock);
    PaperclipCache::default().view(state, &mut snapshot);
    assert_eq!(snapshot["paperclip"]["state"], "misconfigured");
    assert_eq!(
        snapshot["paperclip"]["last_error"],
        "Check the Flow config.json file."
    );
}

#[test]
fn keychain_read_deadline_is_down_but_other_keychain_errors_are_setup_errors() {
    for (kind, state) in [
        (io::ErrorKind::TimedOut, "down"),
        (io::ErrorKind::PermissionDenied, "misconfigured"),
    ] {
        let error = KeychainReadError::wrap(kind.into());
        assert_eq!(health_failure(&error).view().0, state);
    }
}

#[test]
fn health_failure_only_calls_typed_setup_errors_misconfigured() {
    let invalid_data = invalid("invalid Paperclip response line");
    assert_eq!(health_failure(&invalid_data).view().0, "down");

    let Err(error) = Client::new("http://127.0.0.1:1", Some("bad\nkey"), None) else {
        panic!("accepted bad read key");
    };
    assert_eq!(health_failure(&error).view().0, "misconfigured");
}
