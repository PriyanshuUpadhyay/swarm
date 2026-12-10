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

pub(super) fn commit(dir: &Path, file: &str) {
    commit_with_hooks(dir, file, false);
}

pub(super) fn commit_with_hooks(dir: &Path, file: &str, bypass_hooks: bool) {
    std::fs::write(dir.join(file), "x\n").unwrap();
    let mut commit_args = vec![];
    if bypass_hooks {
        commit_args.extend(["-c", "core.hooksPath=/dev/null"]);
    }
    commit_args.extend([
        "-c",
        "user.email=t@t",
        "-c",
        "user.name=t",
        "commit",
        "-q",
        "-m",
        file,
    ]);
    for args in [vec!["add", file], commit_args] {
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
pub(super) fn chat(root: &Path, main: &Path, name: &str, session: Option<&str>) -> Task {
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

    // Overlong names cut at a word boundary when that keeps at least half the 38-char cap, and
    // otherwise keep the full 38-char cap instead of collapsing to a short prefix.
    assert_eq!(
        chat::named_branch(
            Some("add-space-between-annotation-and-content".into()),
            prompt
        )
        .as_deref(),
        Some("swarm/add-space-between-annotation-and")
    );

    assert_eq!(
        chat::named_branch(
            Some("fix-crash-internationalizationconfigurationrepository".into()),
            prompt
        )
        .as_deref(),
        Some("swarm/fix-crash-internationalizationconfigur")
    );

    assert_eq!(
        chat::named_branch(Some("a".repeat(45)), prompt).as_deref(),
        Some(format!("swarm/{}", "a".repeat(38)).as_str())
    );

    // No helper, a model that is off, or a passed deadline give the word rules (ADR 0158).
    assert_eq!(
        chat::named_branch(None, prompt).as_deref(),
        Some("swarm/fix-flaky-smoke-test")
    );
}

#[test]
fn prompt_cleaning_strips_noise_and_keeps_short_fenced_context() {
    let noisy = "/plan /Users/me/.swarm/uploads/shot.png https://example.com/pr/9 Fix sidebar scroll\n```rust\nfn main() {}\n```";
    assert_eq!(
        chat::named_branch(None, noisy).as_deref(),
        Some("swarm/fix-sidebar-scroll")
    );

    assert_eq!(
        chat::named_branch(
            None,
            "Please look at this:\n```npm test``` fails\nFix login spec timeout"
        )
        .as_deref(),
        Some("swarm/look-npm-test-fails-fix")
    );

    // A short or mostly-filler lead keeps fenced trace context; image-only prompts return None.
    assert_eq!(
        chat::named_branch(
            None,
            "Can you fix this?\n```\nthread panicked in parser\n```"
        )
        .as_deref(),
        Some("swarm/fix-thread-panicked-parser")
    );

    assert_eq!(
        chat::named_branch(None, "/Users/me/.swarm/uploads/shot.png"),
        None
    );

    // Mixed list/fence syntax that panics vendored `to_mdast` still falls back without panicking.
    assert_eq!(
        chat::named_branch(None, "Fix the build\n1. ```\n- x").as_deref(),
        Some("swarm/fix-build-1-x")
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
fn common_dir_falls_back_to_ancestor_bare_for_hub_root_missing_and_broken_worktree() {
    let dir = hub_fixture("common-dir-bare");
    let bare = std::fs::canonicalize(dir.join(".bare")).unwrap();

    // Hub root and wt/ have no .git, and a missing worktree walks up into wt/.
    assert_eq!(common_dir(&dir), Some(bare.clone()));
    assert_eq!(common_dir(&dir.join("wt/gone")), Some(bare.clone()));

    // A partially deleted worktree with a dangling .git pointer still resolves to the hub.
    let broken = dir.join("wt/broken");
    std::fs::create_dir_all(&broken).unwrap();
    std::fs::write(
        broken.join(".git"),
        format!("gitdir: {}/worktrees/broken\n", bare.display()),
    )
    .unwrap();
    assert_eq!(common_dir(&broken), Some(bare.clone()));

    // A valid nested plain git repo keeps its own .git rather than the outer .bare.
    let nested = dir.join("nested");
    std::fs::create_dir_all(&nested).unwrap();
    assert!(git(&nested, &["init", "-q"]).is_some());

    assert_eq!(
        common_dir(&nested),
        Some(std::fs::canonicalize(nested.join(".git")).unwrap())
    );

    // A nested `.bare` folder inside `wt/main` does not shadow the hub's own `.bare` (keeps
    // main_wall guarding files beside an inner bare repo).
    let inner_bare_parent = dir.join("wt/main/inner");
    std::fs::create_dir_all(&inner_bare_parent).unwrap();
    assert!(git(&inner_bare_parent, &["init", "-q", "--bare", ".bare"]).is_some());
    assert_eq!(common_dir(&inner_bare_parent), Some(bare.clone()));

    // Inside an outer non-bare git repo: a dangling `.git` with no hub returns None (does not
    // leak to the outer repo), while a broken worktree inside a hub still finds its `.bare`.
    let outer = std::env::temp_dir().join(format!("swarm-outer-git-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&outer);
    std::fs::create_dir_all(outer.join("dangling")).unwrap();
    std::fs::create_dir_all(outer.join("hub/wt/broken")).unwrap();
    assert!(git(&outer, &["init", "-q"]).is_some());
    std::fs::write(outer.join("dangling/.git"), "gitdir: /nonexistent/x\n").unwrap();
    assert_eq!(common_dir(&outer.join("dangling")), None);

    assert!(git(&outer.join("hub"), &["init", "-q", "--bare", ".bare"]).is_some());
    std::fs::write(
        outer.join("hub/wt/broken/.git"),
        format!("gitdir: {}/hub/.bare/worktrees/broken\n", outer.display()),
    )
    .unwrap();
    assert_eq!(
        common_dir(&outer.join("hub/wt/broken")),
        Some(std::fs::canonicalize(outer.join("hub/.bare")).unwrap())
    );

    // A plain folder named .bare that is not a git repo does not match.
    let fake = std::env::temp_dir().join(format!("swarm-fake-bare-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&fake);
    std::fs::create_dir_all(fake.join(".bare")).unwrap();
    assert_eq!(common_dir(&fake), None);

    let _ = std::fs::remove_dir_all(&outer);
    let _ = std::fs::remove_dir_all(&fake);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn request_drop_queues_and_server_enforces_ownership_and_non_forced_rules() {
    let Some(wt) = real_wt() else {
        eprintln!("skipped: Worktrunk is not installed");
        return;
    };
    let dir = hub_fixture("drop-queue");
    let root = dir.join("home");

    // 1. Trust boundary (ADR 0173): an unlanded branch is refused locally, and even a forged
    //    `drops/<key>.json` with `"force": true` is refused by `serve_landings`.
    let kept = chat(&root, &dir.join("wt/main"), "unlanded", Some("sess-kept"));
    commit(Path::new(&kept.path), "work.txt");
    let err = request_drop(&root, Path::new(&kept.path), None, Some("sess-kept")).unwrap_err();
    assert!(err.contains("1 commit(s)"), "{err}");

    let forged = root
        .join("drops")
        .join(format!("{}.json", key(&kept.repo, &kept.branch)));
    let mut forged_value = serde_json::to_value(&kept).unwrap();
    forged_value["force"] = serde_json::json!(true);
    forged_value["requester_session"] = serde_json::json!("sess-kept");
    forged_value["requester_cwd"] = serde_json::json!(&kept.path);
    write_json(&forged, &forged_value).unwrap();

    serve_landings(&root, &wt);

    let forged_answer = take_result(&forged).expect("forged request gets an error result");
    assert_eq!(forged_answer["ok"], false, "{forged_answer}");
    assert!(
        forged_answer["error"]
            .as_str()
            .unwrap_or_default()
            .contains("1 commit(s)"),
        "{forged_answer}"
    );
    assert!(Path::new(&kept.path).is_dir());
    assert!(read_record(&root, &kept.repo, &kept.branch).is_some());

    // 2. Ownership check: both agent-side `request_drop` and server-side `drop_request` refuse
    //    another session/folder trying to drop a sibling task.
    let clean = chat(&root, &dir.join("wt/main"), "clean", Some("sess-clean"));
    let denied = request_drop(
        &root,
        &dir.join("wt/main"),
        Some("clean"),
        Some("sess-other"),
    )
    .unwrap_err();
    assert!(denied.contains("own task"), "{denied}");

    let other_req = root
        .join("drops")
        .join(format!("{}.json", key(&clean.repo, &clean.branch)));
    let mut other_value = serde_json::to_value(&clean).unwrap();
    other_value["requester_session"] = serde_json::json!("sess-other");
    other_value["requester_cwd"] = serde_json::json!(dir.join("wt/main"));
    write_json(&other_req, &other_value).unwrap();

    serve_landings(&root, &wt);

    let other_answer = take_result(&other_req).expect("server rejects non-owner request");
    assert_eq!(other_answer["ok"], false, "{other_answer}");
    assert!(
        other_answer["error"]
            .as_str()
            .unwrap_or_default()
            .contains("own task"),
        "{other_answer}"
    );
    assert!(Path::new(&clean.path).is_dir());

    // 3. Stale request protection: a queued drop whose `created_unix_s` no longer matches the
    //    recorded task is refused rather than dropping a newer task that reused the branch name.
    let mut stale_value = serde_json::to_value(&clean).unwrap();
    stale_value["created_unix_s"] = serde_json::json!(clean.created_unix_s.saturating_sub(10));
    stale_value["requester_session"] = serde_json::json!("sess-clean");
    stale_value["requester_cwd"] = serde_json::json!(&clean.path);
    write_json(&other_req, &stale_value).unwrap();

    serve_landings(&root, &wt);

    let stale_answer = take_result(&other_req).expect("server rejects stale request");
    assert_eq!(stale_answer["ok"], false, "{stale_answer}");
    assert!(
        stale_answer["error"]
            .as_str()
            .unwrap_or_default()
            .contains("no longer matches"),
        "{stale_answer}"
    );
    assert!(Path::new(&clean.path).is_dir());

    // 4. Clean own task: queued in `drops/`, removed by `serve_landings`, and retry from main
    //    after record removal still collects the completed result.
    let (req, branch) =
        request_drop(&root, Path::new(&clean.path), None, Some("sess-clean")).unwrap();
    assert_eq!(branch, "swarm/clean");
    assert_eq!(req.parent(), Some(root.join("drops").as_path()));
    assert!(req.exists());

    serve_landings(&root, &wt);
    assert!(!Path::new(&clean.path).exists());
    assert!(read_record(&root, &clean.repo, &clean.branch).is_none());

    let (retry_req, retry_branch) = request_drop(
        &root,
        &dir.join("wt/main"),
        Some("clean"),
        Some("sess-clean"),
    )
    .unwrap();
    assert_eq!(retry_req, req);
    assert_eq!(retry_branch, "swarm/clean");

    let answer = take_result(&retry_req).expect("completed drop result");
    assert_eq!(answer["ok"], true, "{answer}");
    assert_eq!(answer["dropped"], "swarm/clean");
    assert_eq!(answer["path"], clean.path);

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn owner_force_drop_removes_broken_worktree_pointer_and_non_force_refuses() {
    let wt = Path::new("wt");
    let dir = hub_fixture("drop-broken");
    let root = dir.join("home");
    let task = chat(&root, &dir.join("wt/main"), "broken", Some("sess-broken"));
    let path = Path::new(&task.path);

    // Forged record pointing at another folder must fail the hub/branch check before reading its
    // `tmp/todo.md`.
    let foreign = dir.join("foreign");
    std::fs::create_dir_all(&foreign).unwrap();
    crate::todo::add(
        &foreign,
        crate::todo::Side::You,
        "Secret item",
        "chair",
        "2026-12-10",
    )
    .unwrap();
    let mut forged_task = task.clone();
    forged_task.path = foreign.to_string_lossy().into_owned();
    let found_hub = hub(&dir.join("wt/main")).unwrap();
    let err = validate_drop(&found_hub, &forged_task, DropCaller::Server).unwrap_err();
    assert!(err.contains("does not match its folder"), "{err}");
    assert!(!err.contains("Secret item"), "{err}");

    // Simulate a partial removal that deleted `.bare/worktrees/broken` while leaving the folder.
    std::fs::remove_dir_all(dir.join(".bare/worktrees/broken")).unwrap();

    // Non-forced drop (owner or agent) refuses and points at `--force`.
    let refused = drop(&root, wt, &dir.join("wt/main"), Some("broken"), false).unwrap_err();
    assert!(refused.contains("--force"), "{refused}");
    assert!(path.is_dir());

    // Open owner asks still block even a forced broken-worktree cleanup (ADR 0183).
    crate::todo::add(
        path,
        crate::todo::Side::You,
        "Finish check",
        "chair",
        "2026-12-10",
    )
    .unwrap();
    let blocked = drop(&root, wt, &dir.join("wt/main"), Some("broken"), true).unwrap_err();
    assert!(blocked.contains("1 open item(s) for you"), "{blocked}");
    assert!(path.is_dir());

    crate::todo::done(path, 1, "done", "owner", "2026-12-10").unwrap();

    // Owner `--force` removes the leftover folder, branch, and task record.
    drop(&root, wt, &dir.join("wt/main"), Some("broken"), true).unwrap();
    assert!(!path.exists());
    assert!(read_record(&root, &task.repo, &task.branch).is_none());
    assert!(!ref_exists(&dir.join(".bare"), "refs/heads/swarm/broken"));

    let _ = std::fs::remove_dir_all(&dir);
}
