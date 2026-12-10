use super::tests::{chat, commit, hub_fixture, real_wt};
use super::*;

#[test]
fn request_drop_queues_and_server_enforces_ownership_and_non_forced_rules() {
    let dummy_wt = Path::new("wt");
    let dir = hub_fixture("drop-queue");
    let root = dir.join("home");

    // 1. Trust boundary (ADR 0173): an unlanded branch is refused locally, and even a forged
    //    `drops/<key>.json` with `"force": true` is refused by `serve_landings`.
    let kept = chat(&root, &dir.join("wt/main"), "unlanded", Some("sess-kept"));
    commit(Path::new(&kept.path), "work.txt");
    let err = request_drop(&root, Path::new(&kept.path), None, Some("sess-kept")).unwrap_err();
    assert!(err.contains("1 commit(s)"), "{err}");

    let (forged, _, _) = drop_paths(&root, &kept.repo, &kept.branch);
    let mut forged_value = serde_json::to_value(&kept).unwrap();
    forged_value["force"] = serde_json::json!(true);
    forged_value["requester_session"] = serde_json::json!("sess-kept");
    forged_value["requester_cwd"] = serde_json::json!(&kept.path);
    write_json(&forged, &forged_value).unwrap();

    serve_landings(&root, dummy_wt);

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

    // 2. Ownership check: both agent-side `request_drop` and server-side `serve_drop` refuse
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

    let (other_req, clean_taking, _) = drop_paths(&root, &clean.repo, &clean.branch);
    let mut other_value = serde_json::to_value(&clean).unwrap();
    other_value["requester_session"] = serde_json::json!("sess-other");
    other_value["requester_cwd"] = serde_json::json!(dir.join("wt/main"));
    write_json(&other_req, &other_value).unwrap();

    serve_landings(&root, dummy_wt);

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

    // 3. Stale request protection and retry ownership: stale `created_unix_s` is refused, and a
    //    branched session (`sess-branch` in-flight `.taking`) can retry from main while another
    //    session (`sess-other`) is refused.
    let mut stale_value = serde_json::to_value(&clean).unwrap();
    stale_value["created_unix_s"] = serde_json::json!(clean.created_unix_s.saturating_sub(10));
    stale_value["requester_session"] = serde_json::json!("sess-clean");
    stale_value["requester_cwd"] = serde_json::json!(&clean.path);
    write_json(&other_req, &stale_value).unwrap();

    serve_landings(&root, dummy_wt);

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

    write_json(
        &clean_taking,
        &serde_json::json!({"requester_session": "sess-branch"}),
    )
    .unwrap();
    let branch_retry = request_drop(
        &root,
        &dir.join("wt/main"),
        Some("clean"),
        Some("sess-branch"),
    )
    .unwrap();
    assert_eq!(branch_retry.0, other_req);

    let stolen = request_drop(
        &root,
        &dir.join("wt/main"),
        Some("clean"),
        Some("sess-other"),
    )
    .unwrap_err();
    assert!(stolen.contains("own task"), "{stolen}");
    let _ = std::fs::remove_file(&clean_taking);

    // 4. Clean own task: queued in `drops/`, removed by `serve_landings`, and retry from main
    //    after record removal refuses non-owners while letting the requester collect the answer.
    let Some(wt) = real_wt() else {
        eprintln!("skipped part 4: Worktrunk is not installed");
        let _ = std::fs::remove_dir_all(&dir);
        return;
    };

    let (req, branch) =
        request_drop(&root, Path::new(&clean.path), None, Some("sess-clean")).unwrap();
    assert_eq!(branch, "swarm/clean");
    assert_eq!(req, other_req);
    assert!(req.exists());

    serve_landings(&root, &wt);
    assert!(!Path::new(&clean.path).exists());
    assert!(read_record(&root, &clean.repo, &clean.branch).is_none());

    let non_owner_retry = request_drop(
        &root,
        &dir.join("wt/main"),
        Some("clean"),
        Some("sess-other"),
    )
    .unwrap_err();
    assert!(non_owner_retry.contains("own task"), "{non_owner_retry}");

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

    // A symlink pointing at a broken worktree is rejected so `--force` never follows a symlink.
    let link = dir.join("wt/link");
    std::os::unix::fs::symlink(path, &link).unwrap();
    let mut link_task = task.clone();
    link_task.path = link.to_string_lossy().into_owned();
    let link_err =
        validate_drop(&found_hub, &link_task, DropCaller::Owner { force: true }).unwrap_err();
    assert!(link_err.contains("does not match its folder"), "{link_err}");
    let _ = std::fs::remove_file(&link);

    // Folders that hold `main`/`.bare` or sit inside `main` are rejected even with a crafted `.git`
    // pointer, so `--force` can never delete `wt/`, `main/`, or `.bare/`.
    let wt_parent = dir.join("wt");
    let wt_git = wt_parent.join(".git");
    std::fs::write(
        &wt_git,
        format!("gitdir: {}/.bare/worktrees/crafted\n", dir.display()),
    )
    .unwrap();
    let mut ancestor_task = task.clone();
    ancestor_task.path = wt_parent.to_string_lossy().into_owned();
    let ancestor_err = validate_drop(
        &found_hub,
        &ancestor_task,
        DropCaller::Owner { force: true },
    )
    .unwrap_err();
    assert!(
        ancestor_err.contains("does not match its folder"),
        "{ancestor_err}"
    );
    let _ = std::fs::remove_file(&wt_git);

    let inside_main = dir.join("wt/main/sub");
    std::fs::create_dir_all(&inside_main).unwrap();
    std::fs::write(
        inside_main.join(".git"),
        format!("gitdir: {}/.bare/worktrees/crafted\n", dir.display()),
    )
    .unwrap();
    let mut inside_task = task.clone();
    inside_task.path = inside_main.to_string_lossy().into_owned();
    let inside_err =
        validate_drop(&found_hub, &inside_task, DropCaller::Owner { force: true }).unwrap_err();
    assert!(
        inside_err.contains("does not match its folder"),
        "{inside_err}"
    );
    let _ = std::fs::remove_dir_all(&inside_main);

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

    // Custom worktree folder (not a direct sibling of `wt/main`) also cleans under owner `--force`.
    let custom_dir = dir.join("custom-wt/custom");
    std::fs::create_dir_all(&custom_dir).unwrap();
    std::fs::write(
        custom_dir.join(".git"),
        format!("gitdir: {}/.bare/worktrees/custom\n", dir.display()),
    )
    .unwrap();

    let mut custom_task = task.clone();
    custom_task.branch = "swarm/custom".into();
    custom_task.path = custom_dir.to_string_lossy().into_owned();
    write_json(
        &record_path(&root, &custom_task.repo, &custom_task.branch),
        &custom_task,
    )
    .unwrap();

    drop(&root, wt, &dir.join("wt/main"), Some("custom"), true).unwrap();
    assert!(!custom_dir.exists());

    let _ = std::fs::remove_dir_all(&dir);
}
