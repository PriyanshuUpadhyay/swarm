use super::*;

/// A bare hub with `wt/main` on `main` and one commit, in a fresh temp folder.
pub(crate) fn hub_fixture(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("swarm-task-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let dir = std::fs::canonicalize(dir).unwrap();
    let sh = |script: &str| {
        let status = Command::new("/bin/sh")
            .args(["-c", script])
            .current_dir(&dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .status()
            .unwrap();
        assert!(status.success(), "{script}");
    };
    sh(
        "git init -q --bare .bare && git -C .bare symbolic-ref HEAD refs/heads/main \
        && git --git-dir=.bare worktree add -q --orphan -b main wt/main \
        && echo a > wt/main/a.txt && git -C wt/main add a.txt \
        && git -C wt/main -c user.email=t@t -c user.name=t commit -q -m a",
    );
    dir
}

/// Worktrunk itself, not a wrapper on PATH that may refuse a hub in a temp folder.
fn real_wt() -> Option<PathBuf> {
    let home = PathBuf::from(std::env::var_os("HOME")?);
    [
        home.join(".cargo/bin/wt"),
        PathBuf::from("/opt/homebrew/bin/wt"),
    ]
    .into_iter()
    .find(|path| path.is_file())
}

fn commit(dir: &Path, file: &str) {
    std::fs::write(dir.join(file), "x\n").unwrap();
    for args in [
        vec!["add", file],
        vec![
            "-c",
            "user.email=t@t",
            "-c",
            "user.name=t",
            "commit",
            "-q",
            "-m",
            file,
        ],
    ] {
        assert!(
            Command::new("git")
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .arg("-C")
                .arg(dir)
                .args(&args)
                .status()
                .unwrap()
                .success()
        );
    }
}

/// A chat worktree on `swarm/<name>` from local main, with its record as the app writes it.
fn chat(root: &Path, main: &Path, name: &str, session: Option<&str>) -> Task {
    let path = main.parent().unwrap().join(name);
    let branch = format!("{PREFIX}{name}");

    git(
        main,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            &branch,
            path.to_str().unwrap(),
        ],
    )
    .unwrap();
    record_chat(root, &path, session.map(String::from))
        .unwrap()
        .0
}

#[test]
fn drop_refuses_a_task_with_commits_main_lacks() {
    let Some(wt) = real_wt() else {
        eprintln!("skipped: Worktrunk is not installed");
        return;
    };
    let dir = hub_fixture("drop");
    let root = dir.join("home");
    let task = chat(&root, &dir.join("wt/main"), "keep", None);
    commit(Path::new(&task.path), "c.txt");
    let refused = drop(&root, &wt, &dir.join("wt/main"), Some("keep"), false).unwrap_err();
    assert!(refused.contains("1 commit(s)"), "{refused}");
    assert!(
        refused.contains("swarm task drop swarm/keep --force"),
        "{refused}"
    );
    assert!(Path::new(&task.path).is_dir());
}

#[test]
fn drop_keeps_a_task_with_an_open_owner_ask_also_with_force() {
    let Some(wt) = real_wt() else {
        eprintln!("skipped: Worktrunk is not installed");
        return;
    };
    let dir = hub_fixture("drop-todo");
    let root = dir.join("home");
    let task = chat(&root, &dir.join("wt/main"), "asks", None);
    let path = Path::new(&task.path);

    crate::todo::add(
        path,
        crate::todo::Side::You,
        "Approve the push",
        "chair",
        "2026-12-08",
    )
    .unwrap();
    crate::todo::exclude_tmp(path).unwrap();

    for force in [false, true] {
        let refused = drop(&root, &wt, &dir.join("wt/main"), Some("asks"), force).unwrap_err();
        assert!(refused.contains("1 open item(s) for you: #1"), "{refused}");
        let command = format!("swarm todo --in '{}' done <id>", path.display());
        assert!(refused.contains(&command), "{refused}");
        assert!(path.is_dir());
    }

    crate::todo::done(path, 1, "owner withdrew it", "owner", "2026-12-08").unwrap();
    drop(&root, &wt, &dir.join("wt/main"), Some("asks"), false).unwrap();
    assert!(!path.exists());
}

#[test]
fn sweep_keeps_a_worktree_with_an_open_owner_ask() {
    let dir = hub_fixture("sweep-todo");
    let root = dir.join("home");
    let task = chat(&root, &dir.join("wt/main"), "asks", None);

    crate::todo::add(
        Path::new(&task.path),
        crate::todo::Side::You,
        "Approve the push",
        "chair",
        "2026-12-08",
    )
    .unwrap();

    let report = sweep(
        &root,
        &dir.join("wt/main"),
        false,
        std::time::Duration::ZERO,
    )
    .unwrap();

    let entry = report
        .worktrees
        .iter()
        .find(|entry| entry.branch.as_deref() == Some("swarm/asks"))
        .unwrap();
    assert_eq!(entry.verdict, "keep");
    assert!(
        entry.reason.contains("1 open item(s) for you"),
        "{}",
        entry.reason
    );
}

#[test]
fn the_ref_hook_stops_an_agent_shell_from_moving_main() {
    let dir = hub_fixture("hook");
    let hub = hub(&dir.join("wt/main")).unwrap();
    assert_eq!(install_hook(&hub), None);
    let move_main = |agent: bool| {
        let mut command = Command::new("git");
        command
            .arg("-C")
            .arg(dir.join("wt/main"))
            .args(["update-ref", "refs/heads/main", "HEAD"]);
        for name in AGENT_MARKERS {
            command.env_remove(name);
        }
        if agent {
            command.env("SWARM_AGENT_ID", "coder");
        }
        command.output().unwrap()
    };
    let refused = move_main(true);
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("swarm task land"));
    assert!(move_main(false).status.success());
}

#[test]
fn a_model_name_becomes_a_safe_branch_and_none_falls_back_to_the_words() {
    let prompt = "Can you fix the flaky smoke test please";
    assert_eq!(
        chat::named_branch(Some(" Fix Login Timeout!\n".into()), prompt).as_deref(),
        Some("swarm/fix-login-timeout")
    );
    // No helper, a model that is off, or a passed deadline give the word rules (ADR 0158).
    assert_eq!(
        chat::named_branch(None, prompt).as_deref(),
        Some("swarm/fix-flaky-smoke-test")
    );
}

#[test]
fn a_record_answers_only_for_its_own_branch() {
    let root = std::env::temp_dir().join(format!("swarm-task-key-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);

    let task = Task {
        branch: "swarm/a/b".into(),
        path: "/x".into(),
        repo: "/repo".into(),
        default: "main".into(),
        session: None,
        agent: None,
        created_unix_s: 0,
    };

    write_json(&record_path(&root, "/repo", "swarm/a/b"), &task).unwrap();
    assert_eq!(read_record(&root, "/repo", "swarm/a/b"), Some(task));

    // `swarm/a-b` shares the file name of `swarm/a/b` and must not read its record.
    assert_eq!(read_record(&root, "/repo", "swarm/a-b"), None);

    assert_eq!(task_name("swarm/swarm/x"), "swarm/x");
    std::fs::remove_dir_all(&root).unwrap();
}

#[test]
fn an_open_ask_reason_stays_short_for_long_and_many_items() {
    let dir = crate::paths::scratch("task-asks-short").unwrap();
    let side = crate::todo::Side::You;
    crate::todo::add(&dir, side, &"a".repeat(150_000), "chair", "2026-12-08").unwrap();
    for n in 2..=7 {
        crate::todo::add(&dir, side, &format!("ask {n}"), "chair", "2026-12-08").unwrap();
    }

    let why = open_asks(&dir).unwrap();
    assert!(why.len() < 500, "{} bytes", why.len());
    assert!(why.contains("7 open item(s) for you: #1 aaa"), "{why}");
    assert!(why.contains("#5 ask 5, and 2 more"), "{why}");
    assert!(!why.contains("#6"), "{why}");
}

#[test]
fn the_exclude_line_is_written_once_at_a_hub_root() {
    let dir = hub_fixture("exclude-once");
    std::fs::write(dir.join(".git"), "gitdir: ./.bare\n").unwrap();

    crate::todo::exclude_tmp(&dir).unwrap();
    crate::todo::exclude_tmp(&dir).unwrap();

    let exclude = std::fs::read_to_string(dir.join(".bare/info/exclude")).unwrap();
    assert_eq!(
        exclude.lines().filter(|line| *line == "/tmp/").count(),
        1,
        "{exclude}"
    );
}

#[test]
fn landing_requires_full_range_approve_on_current_head() {
    let dir = hub_fixture("land-review-gate");
    // review_check.py puts /tmp/ in git-common-dir/info/exclude so review runs stay untracked.
    std::fs::write(dir.join(".bare/info/exclude"), "/tmp/\n").unwrap();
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

    // A new commit invalidates HEAD1's APPROVE, and an incremental head1..head2 APPROVE chains cleanly.
    commit(path, "two.txt");
    let head2 = git(path, &["rev-parse", "HEAD"]).unwrap();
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

    // Full-range APPROVE covering HEAD3 succeeds.
    write_run(
        "range-10",
        serde_json::json!({"base": base, "head": head3, "patch": false}),
        "Status: done 666666666666\nUses:\nVerdict: APPROVE (3 of 3 units)\n",
    );
    assert!(request_landing(&root, path, None, None).is_ok());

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
