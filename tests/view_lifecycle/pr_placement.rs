fn pr_origin(fixture: &Fixture, numbers: &[u64]) -> String {
    let origin = fixture.root.join("origin").to_string_lossy().into_owned();
    fixture.git(&["clone", "-q", &fixture.repo, &origin]);
    fixture.git(&["remote", "add", "origin", &origin]);
    let head = fixture.git(&["rev-parse", "HEAD"]);

    for number in numbers {
        lifecycle::check_git(
            &origin,
            &["update-ref", &format!("refs/pull/{number}/head"), &head],
        )
        .unwrap();
    }
    head
}

isolated!(pr_placement_rejects_another_repository_response, |f| {
    f.commit();
    let head = pr_origin(&f, &[7]);
    f.git(&["checkout", "-qb", "feature"]);
    f.pr_response(7, "feature", false, &head);
    let response = f.root.join("gh-pr-json");
    let mut details: Value = serde_json::from_str(&fs::read_to_string(&response).unwrap()).unwrap();
    details["url"] = "https://github.com/other/project/pull/7".into();
    fs::write(response, details.to_string()).unwrap();

    for expected_repo in [None, Some("fixture/project")] {
        assert!(
            lifecycle::create_workspace_for_repo(
                &f.home,
                &f.project(),
                &f.owner,
                &f.request("", json!({"mode":"pr","pr":7})),
                expected_repo,
            )
            .is_err()
        );
    }
    assert!(swarm::view::pr_meta::read_pr_meta(std::path::Path::new(&f.repo)).is_none());
    assert!(!f.root.join("workspaces").exists());
    assert_eq!(f.git(&["branch", "--show-current"]), "feature");
    assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
});

isolated!(automated_pr_placement_skips_checkout_hooks, |f| {
    use std::os::unix::fs::PermissionsExt;

    f.commit();
    let head = pr_origin(&f, &[7, 8]);
    let hooks = f.root.join("hooks");
    fs::create_dir(&hooks).unwrap();
    let hook = hooks.join("post-checkout");
    fs::write(
        &hook,
        "#!/bin/sh\nprintf ran >> \"$HOME/post-checkout-marker\"\n",
    )
    .unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    f.git(&["config", "core.hooksPath", hooks.to_str().unwrap()]);
    f.pr_response(7, "fork/review", true, &head);

    let (automated, _, created) = lifecycle::create_workspace_for_repo(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":7})),
        Some("fixture/project"),
    )
    .unwrap();
    assert!(created);
    assert_eq!(
        lifecycle::check_git(&automated, &["rev-parse", "HEAD"]).unwrap(),
        head
    );
    assert!(!f.root.join("post-checkout-marker").exists());

    // A manual placement proves the executable hook is effective in this fixture.
    f.pr_response(8, "fork/review", true, &head);
    let (_, _, manual_created) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":8})),
    )
    .unwrap();
    assert!(manual_created);
    assert_eq!(
        fs::read_to_string(f.root.join("post-checkout-marker")).unwrap(),
        "ran"
    );
});

isolated!(same_branch_pr_starts_keep_the_first_checkout_identity, |f| {
    f.commit();
    let head = pr_origin(&f, &[7, 8]);
    f.git(&["checkout", "-qb", "feature"]);
    f.pr_response(7, "feature", false, &head);
    let (first, _, created) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":7})),
    )
    .unwrap();
    assert_eq!(first, f.repo);
    assert!(!created);
    let first_meta = swarm::view::pr_meta::read_pr_meta(std::path::Path::new(&first)).unwrap();
    assert_eq!(first_meta.pr, 7);
    assert!(first_meta.detached_oid.is_none());

    f.pr_response(8, "feature", false, &head);
    let (second, _, created) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":8})),
    )
    .unwrap();
    assert_eq!(second, first);
    assert!(!created);
    let second_meta = swarm::view::pr_meta::read_pr_meta(std::path::Path::new(&second)).unwrap();
    assert_eq!(second_meta.pr, 8);

    let common = format!("{}/.git", f.repo);
    lifecycle::verify_pr_checkout(&f.home, &first, &common, &first_meta).unwrap();
    lifecycle::verify_pr_checkout(&f.home, &second, &common, &second_meta).unwrap();
    assert_eq!(f.git(&["branch", "--show-current"]), "feature");
    assert_eq!(f.git(&["rev-parse", "HEAD"]), head);
});

isolated!(remote_only_default_branch_is_kept_in_pr_metadata, |f| {
    f.commit();
    f.git(&["branch", "-m", "trunk"]);
    let head = pr_origin(&f, &[7]);
    assert!(lifecycle::check_git(&f.repo, &["symbolic-ref", "refs/remotes/origin/HEAD"]).is_err());
    f.pr_response(7, "trunk", false, &head);

    let (path, _, created) = lifecycle::create_workspace(
        &f.home,
        &f.project(),
        &f.owner,
        &f.request("", json!({"mode":"pr","pr":7})),
    )
    .unwrap();
    assert!(created);
    assert_ne!(path, f.repo);
    assert!(lifecycle::check_git(&path, &["branch", "--show-current"]).unwrap().is_empty());
    let meta = swarm::view::pr_meta::read_pr_meta(std::path::Path::new(&path)).unwrap();
    assert!(meta.is_default_branch);
    assert_eq!(meta.head_ref_name, "trunk");
    assert_eq!(meta.detached_oid.as_deref(), Some(head.as_str()));
    assert_eq!(f.git(&["branch", "--show-current"]), "trunk");
});
