use super::tests::{chat, commit, commit_with_hooks, hub_fixture};
use super::*;

#[test]
fn landing_requires_full_range_approve_on_current_head() {
    let dir = hub_fixture("land-review-gate");
    let root = dir.join("home");
    let task = chat(&root, &dir.join("wt/main"), "gated", None);
    let path = Path::new(&task.path);
    commit(path, "one.txt");
    let base = git(path, &["merge-base", "main", "HEAD"]).unwrap();
    let head1 = git(path, &["rev-parse", "HEAD"]).unwrap();

    let assert_refused = |needle: &str| {
        let err = request_landing(&root, path, None, None).unwrap_err();
        assert!(err.contains(needle), "expected `{needle}` in `{err}`");
    };

    assert_refused("review");
    assert!(request_landing(&root, path, None, Some("   ")).is_err());

    let (override_req, _) =
        request_landing(&root, path, None, Some("owner approved docs-only fix")).unwrap();
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&override_req).unwrap()).unwrap();
    assert_eq!(saved["skip_review"], "owner approved docs-only fix");
    assert_eq!(saved["head"], head1);
    let _ = std::fs::remove_file(&override_req);

    // Server-side skip verification accepts matching HEAD and refuses moved HEAD.
    assert!(landing::check_server_review(path, "main", Some("owner fix"), Some(&head1)).is_ok());
    assert!(
        landing::check_server_review(path, "main", Some("owner fix"), Some("000000000000"))
            .unwrap_err()
            .contains("HEAD moved")
    );

    let write_run = |name: &str, target: serde_json::Value, verdict: &str| {
        let run = path.join("tmp/review-check").join(name);
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("target.json"), target.to_string()).unwrap();
        std::fs::write(run.join("03-verdict.md"), verdict).unwrap();
        run
    };

    write_run(
        "local-01",
        serde_json::json!({"base": base, "head": serde_json::Value::Null, "patch": false}),
        "Status: done 101010101010\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    assert_refused("local review");

    // Multi-byte non-ASCII head in target.json must not panic when formatting refusal detail.
    write_run(
        "range-00-utf8",
        serde_json::json!({"base": base, "head": "aaaaaaaaaaaé", "patch": false}),
        "Status: done 000000000000\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    assert_refused("not HEAD");

    write_run(
        "range-01",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 111111111111\nUses:\nVerdict: REQUEST CHANGES (1 fix)\n",
    );
    assert_refused("REQUEST CHANGES");

    write_run(
        "range-02",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: blocked gate failed\nUses:\nVerdict: APPROVE (0 fix)\n",
    );
    assert_refused("Status: blocked");

    write_run(
        "range-03",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 121212121212\nUses:\nVerdict: STALE (1 of 1 units)\n",
    );
    assert_refused("STALE");

    write_run(
        "range-04",
        serde_json::json!({"base": base, "head": head1, "patch": true}),
        "Status: done 222222222222\nUses:\nVerdict: APPROVE (0 fix)\n",
    );
    assert_refused("--patch");

    // A missing Uses input makes evaluate_verdict refuse as stale end-to-end.
    write_run(
        "range-04b",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 232323232323\nUses: 01-units@aaaa\nVerdict: APPROVE (1 of 1 units)\n",
    );
    assert_refused("verdict is stale");

    write_run(
        "range-05",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 333333333333\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    let (req, branch) = request_landing(&root, path, None, None).unwrap();
    assert_eq!(branch, "swarm/gated");
    assert!(req.exists());
    let _ = std::fs::remove_file(&req);

    // Pre-existing chat without /tmp/ in info/exclude still lands when only tmp/ is untracked.
    let _ = std::fs::remove_file(dir.join(".bare/info/exclude"));
    let (req, _) = request_landing(&root, path, None, None).unwrap();
    let _ = std::fs::remove_file(&req);

    write_run(
        "range-06",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 343434343434\nUses:\nVerdict: REQUEST CHANGES (1 fix)\n",
    );
    assert_refused("REQUEST CHANGES");

    // On HEAD2, newer range-06 (REQUEST CHANGES on base..head1) must supersede older range-05
    // (APPROVE on base..head1) so seen_ranges blocks an incremental head1..head2 chain.
    commit(path, "two.txt");
    let head2 = git(path, &["rev-parse", "HEAD"]).unwrap();
    write_run(
        "range-06b",
        serde_json::json!({"base": head1, "head": head2, "patch": false}),
        "Status: done 345454545454\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    assert_refused("full main..HEAD range");

    // Re-approving base..head1 (even if later marked STALE) lets the incremental chain pass.
    write_run(
        "range-07",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 353535353535\nUses:\nVerdict: STALE (1 of 1 units)\n",
    );
    let (req, _) = request_landing(&root, path, None, None).unwrap();
    let _ = std::fs::remove_file(&req);

    // A full-range REQUEST CHANGES on HEAD2 blocks even when a newer narrow head1..head2 approves.
    write_run(
        "range-08",
        serde_json::json!({"base": base, "head": head2, "patch": false}),
        "Status: done 454545454545\nUses:\nVerdict: REQUEST CHANGES (1 fix)\n",
    );
    assert_refused("REQUEST CHANGES");

    write_run(
        "range-08b",
        serde_json::json!({"base": head1, "head": head2, "patch": false}),
        "Status: done 464646464646\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    assert_refused("REQUEST CHANGES");

    std::fs::remove_dir_all(path.join("tmp/review-check")).unwrap();
    commit(path, "three.txt");
    let head3 = git(path, &["rev-parse", "HEAD"]).unwrap();
    write_run(
        "range-09",
        serde_json::json!({"base": head2, "head": head3, "patch": false}),
        "Status: done 555555555555\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    assert_refused("full main..HEAD range");

    // Full-range APPROVE covering HEAD3 succeeds even after main advances past the reviewed base.
    commit_with_hooks(&dir.join("wt/main"), "main-moved.txt", true);
    let moved_main = git(&dir.join("wt/main"), &["rev-parse", "HEAD"]).unwrap();
    commit_with_hooks(&dir.join("wt/main"), "main-moved-2.txt", true);
    write_run(
        "range-10",
        serde_json::json!({"base": moved_main, "head": head3, "patch": false}),
        "Status: done 666666666666\nUses:\nVerdict: APPROVE (3 of 3 units)\n",
    );
    assert!(request_landing(&root, path, None, None).is_ok());

    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn review_gate_helpers_cover_skip_note_and_staleness() {
    let dir =
        std::env::temp_dir().join(format!("swarm-review-gate-helpers-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let note = review_gate::with_skip_note("ok".into(), &Some("hotfix".into()));
    assert!(note.ends_with("\nSkipped review: hotfix"));

    let run = dir.join("run-01");
    std::fs::create_dir_all(&run).unwrap();
    std::fs::write(run.join("build.json"), "{}\n").unwrap();
    std::fs::write(run.join("snapshot.json"), "{}\n").unwrap();
    std::fs::write(run.join("01-units.md"), "Status: done\n").unwrap();

    let stale = review_gate::stale_verdict_input(
        &run,
        "Uses: 01-units@aaaa, build@bbbb, snapshot@cccc",
        std::time::SystemTime::UNIX_EPOCH,
    );
    assert!(stale.is_some());

    let missing = review_gate::stale_verdict_input(
        &run,
        "Uses: missing-input@dddd",
        std::time::SystemTime::now() + std::time::Duration::from_secs(60),
    );
    assert_eq!(missing.as_deref(), Some("missing-input"));

    let fresh = review_gate::stale_verdict_input(
        &run,
        "Uses: 01-units@aaaa, build@bbbb, snapshot@cccc",
        std::time::SystemTime::now() + std::time::Duration::from_secs(60),
    );
    assert_eq!(fresh, None);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn landing_gate_reads_real_review_check_output() {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("skills/kit/skills/code-review/scripts/review_check.py");
    let dir = hub_fixture("land-real-review-check");
    let root = dir.join("home");
    let task = chat(&root, &dir.join("wt/main"), "realcheck", None);
    let path = Path::new(&task.path);
    commit(path, "note.txt");

    let start = Command::new("python3")
        .args(["-I", script.to_str().unwrap(), "start", "main..HEAD"])
        .env("HOME", &dir)
        .current_dir(path)
        .output()
        .unwrap();

    assert!(
        start.status.success(),
        "review_check start failed: {}",
        String::from_utf8_lossy(&start.stderr)
    );
    let run_dir = PathBuf::from(
        String::from_utf8_lossy(&start.stdout)
            .lines()
            .next()
            .unwrap()
            .trim(),
    );

    assert!(request_landing(&root, path, None, None).is_err());

    let checklist: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(run_dir.join("checklist.json")).unwrap())
            .unwrap();
    let mut rows_by_seat: std::collections::HashMap<String, Vec<String>> = Default::default();

    for (uid, info) in checklist.as_object().unwrap() {
        if uid == "seats" {
            continue;
        }
        let Some(owners) = info.get("owners").and_then(|v| v.as_object()) else {
            continue;
        };

        let mut rules_by_seat: std::collections::HashMap<String, Vec<String>> = Default::default();
        for (rule, seat) in owners {
            rules_by_seat
                .entry(seat.as_str().unwrap().to_owned())
                .or_default()
                .push(rule.clone());
        }

        for (seat, rules) in rules_by_seat {
            rows_by_seat.entry(seat).or_default().push(format!(
                "| {uid} | {} | note.txt:1 | `x` | n/a | plain text fixture | single-line test file |",
                rules.join(", ")
            ));
        }
    }

    for (seat, rows) in rows_by_seat {
        let content = format!(
            "| unit | rule | file:line | quote | kind | problem | proof |\n|---|---|---|---|---|---|---|\n{}\n",
            rows.join("\n")
        );
        std::fs::write(run_dir.join(format!("02-review-{seat}.md")), content).unwrap();
    }

    std::fs::write(
        run_dir.join("02-review-whole.md"),
        "Status: done\nUses:\n\nIntent: add note.txt fixture.\n\n| unit | rule | file:line | quote | kind | problem | proof |\n|---|---|---|---|---|---|---|\n| u1 | - | note.txt:1 | `x` | pass | fixture matches intent | traced single added file |\n",
    )
    .unwrap();

    let verdict = Command::new("python3")
        .args([
            "-I",
            script.to_str().unwrap(),
            "verdict",
            run_dir.file_name().unwrap().to_str().unwrap(),
        ])
        .env("HOME", &dir)
        .current_dir(path)
        .output()
        .unwrap();

    assert!(
        verdict.status.success(),
        "review_check verdict failed: {}\n{}",
        String::from_utf8_lossy(&verdict.stdout),
        String::from_utf8_lossy(&verdict.stderr)
    );

    assert!(request_landing(&root, path, None, None).is_ok());
    std::fs::remove_dir_all(&dir).unwrap();
}
