use super::tests::{chat, commit, hub_fixture};
use super::*;

fn advance_main(main_dir: &Path, file: &str) -> String {
    std::fs::write(main_dir.join(file), "x\n").unwrap();
    let run_git = |args: &[&str]| {
        assert!(
            Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .arg("-C")
                .arg(main_dir)
                .args(args)
                .status()
                .unwrap()
                .success()
        );
    };

    run_git(&["add", file]);
    // Bypass the agent ref-hook so tests can simulate upstream commits advancing main.
    run_git(&[
        "-c",
        "core.hooksPath=/dev/null",
        "-c",
        "user.email=t@t",
        "-c",
        "user.name=t",
        "commit",
        "-q",
        "-m",
        file,
    ]);
    git(main_dir, &["rev-parse", "HEAD"]).unwrap()
}

#[test]
fn landing_requires_full_range_approve_on_current_head() {
    let dir = hub_fixture("land-review-gate");
    let root = dir.join("home");
    let task = chat(&root, &dir.join("wt/main"), "gated", None);
    let path = Path::new(&task.path);
    commit(path, "one.txt");
    let base = git(path, &["merge-base", "main", "HEAD"]).unwrap();
    let head1 = git(path, &["rev-parse", "HEAD"]).unwrap();

    // Missing review must refuse.
    let err = request_landing(&root, path, None, None).unwrap_err();
    assert!(err.contains("review"), "{err}");

    // Blank --skip-review reason must refuse; non-empty reason succeeds and records the override.
    assert!(request_landing(&root, path, None, Some("   ")).is_err());
    let (override_req, _) =
        request_landing(&root, path, None, Some("owner approved docs-only fix")).unwrap();
    let saved: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&override_req).unwrap()).unwrap();
    assert_eq!(saved["skip_review"], "owner approved docs-only fix");
    let _ = std::fs::remove_file(&override_req);

    let write_run = |name: &str, target: serde_json::Value, verdict: &str| {
        let run = path.join("tmp/review-check").join(name);
        std::fs::create_dir_all(&run).unwrap();
        std::fs::write(run.join("target.json"), target.to_string()).unwrap();
        std::fs::write(run.join("03-verdict.md"), verdict).unwrap();
    };

    // Local reviews (`"head": null`) give a clear refusal, not a JSON parse error.
    write_run(
        "local-01",
        serde_json::json!({"base": base, "head": serde_json::Value::Null, "patch": false}),
        "Status: done 101010101010\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    assert!(
        request_landing(&root, path, None, None)
            .unwrap_err()
            .contains("local review")
    );

    // Multi-byte non-ASCII head in target.json must not panic when formatting refusal detail.
    write_run(
        "range-00-utf8",
        serde_json::json!({"base": base, "head": "aaaaaaaaaaaé", "patch": false}),
        "Status: done 000000000000\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    assert!(
        request_landing(&root, path, None, None)
            .unwrap_err()
            .contains("not HEAD")
    );

    // REQUEST CHANGES, blocked status, STALE, and patch-only runs must refuse.
    write_run(
        "range-01",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 111111111111\nUses:\nVerdict: REQUEST CHANGES (1 fix)\n",
    );
    assert!(
        request_landing(&root, path, None, None)
            .unwrap_err()
            .contains("REQUEST CHANGES")
    );

    write_run(
        "range-02",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: blocked gate failed\nUses:\nVerdict: APPROVE (0 fix)\n",
    );
    assert!(
        request_landing(&root, path, None, None)
            .unwrap_err()
            .contains("Status: blocked")
    );

    write_run(
        "range-03",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 121212121212\nUses:\nVerdict: STALE (1 of 1 units)\n",
    );
    assert!(
        request_landing(&root, path, None, None)
            .unwrap_err()
            .contains("STALE")
    );

    write_run(
        "range-04",
        serde_json::json!({"base": base, "head": head1, "patch": true}),
        "Status: done 222222222222\nUses:\nVerdict: APPROVE (0 fix)\n",
    );
    assert!(
        request_landing(&root, path, None, None)
            .unwrap_err()
            .contains("--patch")
    );

    // Valid full-range APPROVE on HEAD1 succeeds.
    write_run(
        "range-05",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 333333333333\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    let (req, branch) = request_landing(&root, path, None, None).unwrap();
    assert_eq!(branch, "swarm/gated");
    assert!(req.exists());
    let _ = std::fs::remove_file(&req);

    // A newer REQUEST CHANGES on the exact same (base, head1) supersedes the older APPROVE.
    write_run(
        "range-06",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 343434343434\nUses:\nVerdict: REQUEST CHANGES (1 fix)\n",
    );
    assert!(
        request_landing(&root, path, None, None)
            .unwrap_err()
            .contains("REQUEST CHANGES")
    );

    // Re-approving head1 restores approval on head1.
    write_run(
        "range-07",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 353535353535\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    let (req, _) = request_landing(&root, path, None, None).unwrap();
    let _ = std::fs::remove_file(&req);

    // A new commit invalidates HEAD1's APPROVE; even if HEAD1's run was rewritten to STALE,
    // an incremental head1..head2 APPROVE chains cleanly through it.
    commit(path, "two.txt");
    let head2 = git(path, &["rev-parse", "HEAD"]).unwrap();
    write_run(
        "range-07",
        serde_json::json!({"base": base, "head": head1, "patch": false}),
        "Status: done 353535353535\nUses:\nVerdict: STALE (1 of 1 units)\n",
    );
    assert!(
        request_landing(&root, path, None, None)
            .unwrap_err()
            .contains("not HEAD")
    );

    write_run(
        "range-08",
        serde_json::json!({"base": head1, "head": head2, "patch": false}),
        "Status: done 444444444444\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    let (req, _) = request_landing(&root, path, None, None).unwrap();
    let _ = std::fs::remove_file(&req);

    // A newer full-range REQUEST CHANGES on HEAD2 overrides the older incremental chain.
    write_run(
        "range-08b",
        serde_json::json!({"base": base, "head": head2, "patch": false}),
        "Status: done 454545454545\nUses:\nVerdict: REQUEST CHANGES (1 fix)\n",
    );
    assert!(
        request_landing(&root, path, None, None)
            .unwrap_err()
            .contains("REQUEST CHANGES")
    );

    // Without an approved base->head2 path, a standalone partial review head2..head3 must refuse.
    std::fs::remove_dir_all(path.join("tmp/review-check")).unwrap();
    commit(path, "three.txt");
    let head3 = git(path, &["rev-parse", "HEAD"]).unwrap();
    write_run(
        "range-09",
        serde_json::json!({"base": head2, "head": head3, "patch": false}),
        "Status: done 555555555555\nUses:\nVerdict: APPROVE (1 of 1 units)\n",
    );
    assert!(
        request_landing(&root, path, None, None)
            .unwrap_err()
            .contains("full main..HEAD range")
    );

    // Full-range APPROVE covering HEAD3 succeeds even after main advances past the reviewed base.
    let moved_main = advance_main(&dir.join("wt/main"), "main-moved.txt");
    let _latest_main = advance_main(&dir.join("wt/main"), "main-moved-2.txt");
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

    // Before verdict runs, landing must refuse.
    assert!(request_landing(&root, path, None, None).is_err());

    // Satisfy every seat in checklist.json and let the real script write 03-verdict.md.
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
