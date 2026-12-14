// Workspace creation and branch selection tests.
isolated!(creates_worktree, |f| {
    f.commit();
    let main = f.git(&["rev-parse", "HEAD"]);
    f.git(&["checkout", "-qb", "feature"]);
    fs::write(PathBuf::from(&f.repo).join("feature.txt"), "feature").unwrap();
    f.git(&["add", "feature.txt"]);
    f.commit();
    let path = f.create("Fix sidebar", json!({}));
    assert_eq!(
        lifecycle::check_git(&path, &["rev-parse", "HEAD"]).unwrap(),
        main
    );
    assert_eq!(
        lifecycle::check_git(&path, &["branch", "--show-current"]).unwrap(),
        "swarm/fix-sidebar"
    );
    assert!(!PathBuf::from(&path).join("feature.txt").exists());
    assert!(f.project().workspaces.iter().any(|w| w.path == path));
    assert!(
        lifecycle::create_workspace(
            &f.home,
            &f.project(),
            &f.owner,
            &f.request("Fix sidebar", json!({}))
        )
        .is_err()
    );
    let bare = f.root.join("hub/.bare");
    fs::create_dir(bare.parent().unwrap()).unwrap();
    f.git(&["clone", "--bare", &f.repo, bare.to_str().unwrap()]);
    f.owner.project_paths = vec![bare.parent().unwrap().to_string_lossy().into_owned()];
    let project = f.project();
    assert!(project.id.starts_with("repository:"));
    let mut request = f.request("Review", json!({"folder":"wt/"}));
    request.project = project.path.clone();
    let path = lifecycle::create_workspace(&f.home, &project, &f.owner, &request)
        .unwrap()
        .0;
    assert_eq!(
        lifecycle::check_git(&path, &["rev-parse", "HEAD"]).unwrap(),
        main
    );
});
isolated!(pr_named_main_keeps_the_hub_default, |f| {
    f.commit();
    f.git(&["branch", "-m", "trunk"]);
    let base = f.git(&["rev-parse", "HEAD"]);
    let hub = f.root.join("hub").to_string_lossy().into_owned();
    let bare = format!("{hub}/.bare");
    let trunk = format!("{hub}/wt/trunk");
    f.git(&["clone", "--bare", &f.repo, &bare]);
    f.git(&["-C", &bare, "config", "remote.origin.followRemoteHEAD", "never"]);
    f.git(&["-C", &bare, "worktree", "add", &trunk, "trunk"]);

    f.git(&["checkout", "-qb", "main"]);
    f.commit();
    f.git(&["update-ref", "refs/pull/7/head", "HEAD"]);
    f.pr_response(7, "main", false, &f.git(&["rev-parse", "HEAD"]));
    f.git(&["checkout", "trunk"]);
    f.repo = hub.clone();
    f.owner.project_paths = vec![hub];

    let review = f.create("Review", json!({"mode":"pr","pr":7}));
    let next = f.create("Next", json!({"base":null}));
    assert_eq!(lifecycle::check_git(&next, &["rev-parse", "HEAD"]).unwrap(), base);
    let project = f.project();
    assert_eq!(project.main_path, Some(trunk));
    let pr = project.workspaces.iter().find(|w| w.path == review).unwrap();
    assert!(!pr.detached && lifecycle::can_delete(&project, pr));
});
isolated!(creates_orphan_and_refuses_unborn_starts, |f| {
    let refs = lifecycle::references(&format!("{}/.git", f.repo)).unwrap();
    assert!(refs.default_branch.is_none());
    assert!(refs.bases.is_empty());
    for extra in [
        json!({"mode":"existing-branch","branch":"main"}),
        json!({"mode":"pr","pr":7}),
        json!({"prefix":"bad//","base":""}),
        json!({"base":"main"}),
    ] {
        assert!(
            lifecycle::create_workspace(
                &f.home,
                &f.project(),
                &f.owner,
                &f.request("Refused", extra)
            )
            .is_err()
        );
        assert!(!f.root.join("workspaces").exists());
    }
    let path = f.create("First task", json!({"base":""}));
    assert_eq!(
        lifecycle::check_git(&path, &["branch", "--show-current"]).unwrap(),
        "swarm/first-task"
    );
    assert!(lifecycle::check_git(&path, &["rev-parse", "--verify", "HEAD"]).is_err());
});
isolated!(existing_local_branch_and_tag, |f| {
    f.commit();
    let head = f.git(&["rev-parse", "HEAD"]);
    for branch in ["fix/local", "v1"] {
        f.git(&["branch", branch]);
        f.git(&["tag", branch]);
        let refs = lifecycle::references(&format!("{}/.git", f.repo)).unwrap();
        assert!(refs.local.iter().any(|b| b == branch));
        let path = f.create(branch, json!({"mode":"existing-branch","branch":branch}));
        assert_eq!(
            lifecycle::check_git(&path, &["branch", "--show-current"]).unwrap(),
            branch
        );
        assert_eq!(
            lifecycle::check_git(&path, &["rev-parse", "HEAD"]).unwrap(),
            head
        );
    }
});
isolated!(held_branches_and_selected_base, |f| {
    f.commit();
    f.git(&["branch", "fix/free"]);
    f.git(&["update-ref", "refs/remotes/origin/fix/free", "HEAD"]);
    let refs = lifecycle::references(&format!("{}/.git", f.repo)).unwrap();
    assert_eq!(refs.held, BTreeSet::from(["main".into()]));
    assert_eq!(refs.branches, vec!["fix/free"]);
    assert_eq!(refs.bases[0], "main");
    for extra in [
        json!({"mode":"existing-branch","branch":"main"}),
        json!({"base":"unknown"}),
        json!({"mode":"pr","pr":0}),
        json!({"folder":""}),
        json!({"prefix":"bad//"}),
    ] {
        assert!(
            lifecycle::create_workspace(
                &f.home,
                &f.project(),
                &f.owner,
                &f.request("Refused", extra)
            )
            .is_err()
        );
    }
    f.git(&["checkout", "-qb", "feature"]);
    f.commit();
    let head = f.git(&["rev-parse", "HEAD"]);
    let path = f.create("From feature", json!({"base":"feature","prefix":""}));
    assert_eq!(
        lifecycle::check_git(&path, &["rev-parse", "HEAD"]).unwrap(),
        head
    );
    assert_eq!(
        lifecycle::check_git(&path, &["branch", "--show-current"]).unwrap(),
        "from-feature"
    );
    assert!(
        lifecycle::create_workspace(&f.home, &f.project(), &f.owner, &f.request(" ", json!({})))
            .is_err()
    );
});
use std::collections::BTreeSet;
isolated!(remote_starts_and_default_references, |f| {
    f.commit();
    let origin = f.root.join("origin").to_string_lossy().into_owned();
    f.git(&["clone", &f.repo, &origin]);
    f.git(&["remote", "add", "origin", &origin]);
    lifecycle::check_git(&origin, &["checkout", "-qb", "fix/remote"]).unwrap();
    lifecycle::check_git(
        &origin,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.com",
            "commit",
            "--allow-empty",
            "-qm",
            "remote",
        ],
    )
    .unwrap();
    f.git(&["fetch", "origin"]);
    f.git(&["remote", "set-head", "origin", "main"]);
    let tracked = f.git(&["rev-parse", "origin/fix/remote"]);
    lifecycle::check_git(
        &origin,
        &[
            "-c",
            "user.name=Fixture",
            "-c",
            "user.email=fixture@example.com",
            "commit",
            "--allow-empty",
            "-qm",
            "latest",
        ],
    )
    .unwrap();
    let head = lifecycle::check_git(&origin, &["rev-parse", "HEAD"]).unwrap();
    lifecycle::check_git(&origin, &["update-ref", "refs/pull/7/head", &head]).unwrap();
    f.pr_response(7, "feat/review-seven", false, &head);
    f.git(&[
        "remote",
        "set-url",
        "origin",
        f.root.join("offline").to_str().unwrap(),
    ]);
    let remote = f.create(
        "Remote work",
        json!({"mode":"existing-branch","branch":"origin/fix/remote"}),
    );
    assert_eq!(
        lifecycle::check_git(&remote, &["rev-parse", "HEAD"]).unwrap(),
        tracked
    );
    assert_eq!(
        lifecycle::check_git(&remote, &["rev-parse", "--abbrev-ref", "@{upstream}"]).unwrap(),
        "origin/fix/remote"
    );
    f.git(&["remote", "set-url", "origin", &origin]);
    fs::write(f.root.join("gh-fail"), "").unwrap();
    assert!(
        lifecycle::create_workspace(
            &f.home,
            &f.project(),
            &f.owner,
            &f.request("PR refused", json!({"mode":"pr","pr":7}))
        )
        .is_err()
    );
    assert!(!f.root.join("workspaces/pr-refused").exists());
    fs::remove_file(f.root.join("gh-fail")).unwrap();
    let pr = f.create("Review seven", json!({"mode":"pr","pr":7}));
    assert_eq!(
        lifecycle::check_git(&pr, &["rev-parse", "HEAD"]).unwrap(),
        head
    );
    assert_eq!(
        lifecycle::check_git(&pr, &["branch", "--show-current"]).unwrap(),
        "feat/review-seven"
    );
    assert!(
        fs::read_to_string(f.root.join("gh-calls"))
            .unwrap()
            .contains("pr view 7 --repo github.com/fixture/project --json number,headRefName,isCrossRepository,headRefOid")
    );
    f.git(&["branch", "-m", "main", "trunk"]);
    f.git(&["remote", "set-head", "origin", "fix/remote"]);
    assert_eq!(
        lifecycle::references(&format!("{}/.git", f.repo))
            .unwrap()
            .default_branch
            .as_deref(),
        Some("fix/remote")
    );
    lifecycle::check_git(&origin, &["branch", "release"]).unwrap();
    f.git(&["fetch", "origin"]);
    f.git(&["remote", "set-head", "origin", "release"]);
    let refs = lifecycle::references(&format!("{}/.git", f.repo)).unwrap();
    assert_eq!(refs.default_branch.as_deref(), Some("origin/release"));
    assert_eq!(refs.remote[0], "origin/release");
    assert_eq!(refs.bases[0], "origin/release");
    assert!(!refs.remote.iter().any(|s| s == "origin/HEAD"));
});
isolated!(pr_worktree_correlates_head_ref_without_local_branch_collision, |f| {
    f.commit();
    let origin = f.root.join("origin").to_string_lossy().into_owned();
    f.git(&["clone", "-q", &f.repo, &origin]);
    f.git(&["remote", "add", "origin", &origin]);
    f.git(&["fetch", "-q", "origin"]);
    f.git(&["remote", "set-head", "origin", "main"]);
    let head = lifecycle::check_git(&origin, &["rev-parse", "HEAD"]).unwrap();
    for num in [7, 8, 9] {
        lifecycle::check_git(&origin, &["update-ref", &format!("refs/pull/{num}/head"), &head])
            .unwrap();
    }

    // 1. Same-repo PR whose headRefName is absent locally creates a worktree on headRefName.
    f.pr_response(7, "feat/review-seven", false, &head);
    let (pr7, _, created) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":7})),
    )
    .unwrap();
    assert!(created);
    assert_eq!(
        lifecycle::check_git(&pr7, &["branch", "--show-current"]).unwrap(),
        "feat/review-seven"
    );

    // 2. Opening PR #7 again while feat/review-seven is checked out reuses that worktree cleanly.
    let (reused, _, created_again) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":7})),
    )
    .unwrap();
    assert_eq!((reused.as_str(), created_again), (pr7.as_str(), false));

    // 3. A free local head branch keeps its commit while the PR gets a detached checkout.
    f.git(&["branch", "feat/local-conflict"]);
    f.pr_response(8, "feat/local-conflict", false, &head);

    let (pr8, _, created_pr8) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":8})),
    )
    .unwrap();
    assert!(created_pr8);
    assert_eq!(
        lifecycle::check_git(&pr8, &["branch", "--show-current"]).unwrap(),
        ""
    );

    let meta8 = swarm::view::pr_meta::read_pr_meta(std::path::Path::new(&pr8)).unwrap();
    assert_eq!(meta8.pr, 8);
    assert_eq!(meta8.head_ref_name, "feat/local-conflict");
    assert!(!meta8.is_cross_repository);

    // Discovery exposes the correlated headRefName on the detached PR worktree.
    lifecycle::remember(&mut f.owner, &pr8, &f.repo);
    let mut snap = json!({"sessions":[],"agents":{}});
    Discovery::default().augment(&mut snap, &f.owner, 100);
    let built = tree::build(&snap, &f.owner);
    let ws8 = built.workspace(&pr8).unwrap().1;
    assert_eq!(ws8.branch.as_deref(), Some("feat/local-conflict"));
    assert!(ws8.detached);
    assert_eq!(ws8.mark, None);

    // Reopening PR #8 reuses the existing detached PR worktree.
    let (reused8, _, created8_again) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":8})),
    )
    .unwrap();
    assert_eq!((reused8.as_str(), created8_again), (pr8.as_str(), false));

    // Removing the collision must make a real branch, not reuse the detached fallback.
    f.git(&["branch", "-D", "feat/local-conflict"]);
    let (named8, _, created_named8) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":8})),
    )
    .unwrap();

    assert!(created_named8);
    assert_ne!(named8, pr8);
    assert_eq!(
        lifecycle::check_git(&named8, &["branch", "--show-current"]).unwrap(),
        "feat/local-conflict"
    );

    // 4. Fork PR with headRefName == main never reuses main and stays detached + not hub_main.
    f.pr_response(9, "main", true, &head);
    let (pr9, _, created_pr9) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":9})),
    )
    .unwrap();
    assert!(created_pr9);
    assert_ne!(pr9, f.repo);

    let meta9 = swarm::view::pr_meta::read_pr_meta(std::path::Path::new(&pr9)).unwrap();
    assert!(meta9.is_cross_repository);

    lifecycle::remember(&mut f.owner, &pr9, &f.repo);
    let mut snap9 = json!({"sessions":[],"agents":{}});
    Discovery::default().augment(&mut snap9, &f.owner, 100);
    let built9 = tree::build(&snap9, &f.owner);
    let ws9 = built9.workspace(&pr9).unwrap().1;
    assert!(!ws9.hub_main);
    assert!(ws9.pr_meta.as_ref().unwrap().is_cross_repository);

    // A new PR commit gets a fresh snapshot without resetting the old review or its work.
    fs::write(PathBuf::from(&pr9).join("review-notes"), "keep notes").unwrap();
    lifecycle::check_git(
        &origin,
        &[
            "-c", "user.name=F", "-c", "user.email=f@e",
            "commit", "--allow-empty", "-qm", "updated PR",
        ],
    )
    .unwrap();

    let updated = lifecycle::check_git(&origin, &["rev-parse", "HEAD"]).unwrap();
    lifecycle::check_git(&origin, &["update-ref", "refs/pull/9/head", &updated]).unwrap();
    f.pr_response(9, "main", true, &updated);

    let (fresh9, _, created_fresh9) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":9})),
    )
    .unwrap();

    assert!(created_fresh9);
    assert_ne!(fresh9, pr9);
    assert_eq!(
        lifecycle::check_git(&fresh9, &["rev-parse", "HEAD"]).unwrap(), updated
    );
    assert_eq!(lifecycle::check_git(&pr9, &["rev-parse", "HEAD"]).unwrap(), head);
    assert_eq!(
        fs::read_to_string(PathBuf::from(&pr9).join("review-notes")).unwrap(), "keep notes"
    );
});
isolated!(pr_ref_prefix_collisions_preserve_local_branches, |f| {
    f.commit();
    let origin = f.root.join("origin").to_string_lossy().into_owned();
    f.git(&["clone", "-q", &f.repo, &origin]);
    f.git(&["remote", "add", "origin", &origin]);
    let head = f.git(&["rev-parse", "HEAD"]);
    f.commit();
    let local = f.git(&["rev-parse", "HEAD"]);

    for (number, existing, requested) in [
        (10, "parent-block", "parent-block/child"),
        (11, "child-block/child", "child-block"),
    ] {
        f.git(&["branch", existing]);
        lifecycle::check_git(
            &origin, &["update-ref", &format!("refs/pull/{number}/head"), &head]
        ).unwrap();
        f.pr_response(number, requested, false, &head);

        let (path, _, created) = lifecycle::create_workspace(
            &f.home,
            &f.project(),
            &f.owner,
            &f.request("", json!({"mode":"pr","pr":number})),
        )
        .unwrap();

        assert!(created);
        assert_eq!(
            lifecycle::check_git(&path, &["branch", "--show-current"]).unwrap(), ""
        );
        assert_eq!(lifecycle::check_git(&path, &["rev-parse", "HEAD"]).unwrap(), head);
        assert_eq!(f.git(&["rev-parse", existing]), local);

        let meta = swarm::view::pr_meta::read_pr_meta(std::path::Path::new(&path)).unwrap();
        assert_eq!(meta.pr, number);
        assert_eq!(meta.head_ref_name, requested);
        assert!(!meta.is_cross_repository);
    }
});
isolated!(refuses_existing_folder, |f| {
    f.commit();
    fs::create_dir_all(f.root.join("workspaces/occupied")).unwrap();
    fs::write(f.root.join("workspaces/occupied/keep.txt"), "keep").unwrap();
    assert!(
        lifecycle::create_workspace(
            &f.home,
            &f.project(),
            &f.owner,
            &f.request("Occupied", json!({}))
        )
        .is_err()
    );
    assert_eq!(
        fs::read_to_string(f.root.join("workspaces/occupied/keep.txt")).unwrap(),
        "keep"
    );
    assert!(f.git(&["branch", "--list", "swarm/occupied"]).is_empty());
});
isolated!(a_taken_name_offers_its_worktree, |f| {
    f.commit();
    let path = f.create("Fix sidebar", json!({}));
    // New branch on the same name: no git error, but the worktree that has it.
    match lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("Fix sidebar", json!({})),
    ) {
        Err(lifecycle::Error::Exists { branch, path: open }) => {
            assert_eq!(branch, "swarm/fix-sidebar");
            assert_eq!(open.as_deref(), Some(path.as_str()));
        }
        other => panic!("expected Exists, got {:?}", other.map(|r| r.0)),
    }
    // Existing branch on a checked-out branch opens that worktree and makes none.
    let (opened, _, created) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request(
            "Fix sidebar",
            json!({"mode":"existing-branch","branch":"swarm/fix-sidebar"}),
        ),
    )
    .unwrap();
    assert_eq!((opened.as_str(), created), (path.as_str(), false));
    // With the worktree gone, the branch is left; the dialog reopens it as an existing branch.
    f.git(&["worktree", "remove", &path]);
    assert!(matches!(
        lifecycle::create_workspace(
            &f.home,
            &f.project(),
            &f.owner,
            &f.request("Fix sidebar", json!({}))
        ),
        Err(lifecycle::Error::Exists { path: None, .. })
    ));
    let reopened = f.create(
        "Fix sidebar",
        json!({"mode":"existing-branch","branch":"swarm/fix-sidebar"}),
    );
    assert_eq!(
        lifecycle::check_git(&reopened, &["branch", "--show-current"]).unwrap(),
        "swarm/fix-sidebar"
    );
});
isolated!(a_new_branch_starts_from_a_fresh_origin_default, |f| {
    f.commit();
    let origin = f.root.join("origin").to_string_lossy().into_owned();
    f.git(&["clone", "-q", &f.repo, &origin]);
    f.git(&["remote", "add", "origin", &origin]);
    f.git(&["fetch", "-q", "origin"]);
    f.git(&["remote", "set-head", "origin", "main"]);
    let refs = lifecycle::references(&format!("{}/.git", f.repo)).unwrap();
    assert_eq!(refs.bases[0], "origin/main");
    lifecycle::check_git(
        &origin,
        &["-c", "user.name=F", "-c", "user.email=f@e", "commit", "--allow-empty", "-qm", "new"],
    )
    .unwrap();
    let path = f.create("Fresh", json!({"base":"origin/main"}));
    assert_eq!(
        lifecycle::check_git(&path, &["rev-parse", "HEAD"]).unwrap(),
        lifecycle::check_git(&origin, &["rev-parse", "HEAD"]).unwrap()
    );
    assert!(lifecycle::check_git(&path, &["rev-parse", "--verify", "@{upstream}"]).is_err());
});
