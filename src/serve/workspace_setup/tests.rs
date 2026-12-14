//! Tests for server workspace setup.

use super::*;

#[tokio::test]
async fn setup_waiter_keeps_failure_without_poisoning_a_replacement_checkout() {
    let fixture = crate::serve::test_support::Fixture::new();
    let repo = fixture.dir.join("setup-repo");
    let workspace = fixture.dir.join("setup-worktree");
    std::fs::create_dir(&repo).unwrap();
    let cwd = repo.to_str().unwrap();
    let path = workspace.to_str().unwrap();

    lifecycle::check_git(cwd, &["init", "-qb", "main"]).unwrap();

    lifecycle::check_git(
        cwd,
        &[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "--no-gpg-sign",
            "--allow-empty",
            "-qm",
            "base",
        ],
    )
    .unwrap();

    lifecycle::check_git(cwd, &["worktree", "add", "-q", "-b", "feature", path]).unwrap();

    let starts = fixture.app.project_starts(cwd);
    let made = json!({"workspace": path, "created": true});
    let reused = json!({"workspace": path, "created": false});
    let manual = starts
        .prepare(&made, Some("exit 17".into()), false)
        .unwrap()
        .unwrap();
    let waiter = starts.prepare(&reused, None, true).unwrap().unwrap();

    let (original, waited) = tokio::time::timeout(Duration::from_secs(1), async {
        tokio::join!(
            manual.run(&fixture.app, path),
            waiter.run(&fixture.app, path)
        )
    })
    .await
    .expect("setup and its concurrent waiter must finish");
    let expected = json!({"state": "failed", "exit_code": 17});
    assert_eq!(original, expected);
    assert_eq!(waited, expected);

    fixture.app.prune_setups(cwd);
    assert!(starts.prepare(&reused, None, true).unwrap().is_some());

    // Keep the old .git inode alive so the replacement cannot reuse it.
    let old_git = std::fs::File::open(workspace.join(".git")).unwrap();
    lifecycle::check_git(cwd, &["worktree", "remove", path]).unwrap();
    lifecycle::check_git(cwd, &["worktree", "add", "-q", path, "feature"]).unwrap();
    assert!(starts.prepare(&reused, None, true).unwrap().is_none());
    drop(old_git);
}

#[test]
fn setup_chunks_keep_utf8_boundaries_and_replace_invalid_bytes() {
    let mut pending = Vec::new();
    assert_eq!(setup_text(&mut pending, &[b'a', 0xf0, 0x9f], false), "a");
    assert_eq!(
        setup_text(&mut pending, &[0x98, 0x80, 0xff, 0xe2], false),
        "😀�"
    );
    assert_eq!(setup_text(&mut pending, &[], true), "�");
    assert!(pending.is_empty());
}
