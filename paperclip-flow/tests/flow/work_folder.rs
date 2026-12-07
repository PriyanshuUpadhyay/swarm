use super::*;

#[test]
fn missing_boundary_part_refuses_the_start() {
    let state = State::configured();

    // Each work-folder case breaks one term of the check, and no other term refuses it first: each
    // is a full clone, but for `linked` and `plain`, which break the clone term itself.
    let clone = |path: PathBuf| {
        fs::create_dir_all(path.join(".git")).unwrap();
        path
    };
    let elsewhere = TempDir::new();
    let outside = clone(elsewhere.path().join("work"));
    let holds_state = clone(state.root.path().to_owned());
    let inside_state = clone(state.path().join("inside"));
    let work_home = state.work().join("home");
    fs::create_dir(&work_home).unwrap();
    // An owner home that holds the scratch root, so the state terms refuse the next two cases.
    let temp = std::env::temp_dir();

    // Seatbelt cannot nest, so a wrapper inside another sandbox must refuse before the gate.
    let nested = state.owner().join("nested-wrap");
    common::executable(
        &nested,
        &format!(
            "exec /usr/bin/sandbox-exec -p '(version 1)(allow default)(deny file-write* (literal \"/private/var/empty/x\"))' {WRAP} \"$@\""
        ),
    );
    let nested = nested.to_str().unwrap();

    // Owner decision: a linked worktree's git folder is outside the work folder, so git cannot
    // run in the box; the work folder must be a full clone.
    let linked = state.owner().join("linked");
    fs::create_dir(&linked).unwrap();
    fs::write(
        linked.join(".git"),
        "gitdir: /elsewhere/.git/worktrees/linked\n",
    )
    .unwrap();
    let plain = state.owner().join("plain");
    fs::create_dir(&plain).unwrap();

    // A clone in a folder whose files the owner's tools read or run, such as Paperclip's
    // settings or the LaunchAgents.
    let [dot_folder, library] = [".paperclip/work", "Library/LaunchAgents/work"].map(|dir| {
        let work = state.owner().join(dir);
        fs::create_dir_all(work.join(".git")).unwrap();
        work
    });

    let not_inside = "work folder is not inside the owner home";
    let state_term = "work folder holds the Flow state or lies in it";
    let not_clone = "work folder is not a full git clone; make one with `git clone`";
    let settings = "work folder is in the owner's Library or a dot folder of the owner home";

    let (owner, work) = (state.owner(), state.work());
    let refused = |run_id: &str, binary: &str, work: &Path, home: &Path, cause: &str| {
        let api = Api::new();
        let mut wrapper = wrap_with(binary, &state, &api, run_id, "5");
        wrapper.current_dir(work).env("HOME", home);
        assert_refused(&state, &api, wrapper, NO_BOUNDARY, cause);
    };
    refused("work-holds-owner", WRAP, &work, &work_home, not_inside);
    refused("work-outside-owner", WRAP, &outside, &owner, not_inside);

    refused("work-holds-state", WRAP, &holds_state, &temp, state_term);
    refused("work-in-state", WRAP, &inside_state, &temp, state_term);

    let cause = "sandbox cannot start; flow-wrap may itself run inside a sandbox";
    refused("nested-sandbox", nested, &work, &owner, cause);

    refused("linked-worktree", WRAP, &linked, &owner, not_clone);
    refused("not-a-clone", WRAP, &plain, &owner, not_clone);

    refused("owner-dot-folder", WRAP, &dot_folder, &owner, settings);
    refused("owner-library", WRAP, &library, &owner, settings);
}

#[test]
fn trusted_history_is_not_checked_again() {
    let state = State::configured();
    // Imported history often holds an object that git's check refuses, such as a bad time zone.
    let tree = git(&state.work(), &["write-tree"]);
    let commit = format!(
        "tree {tree}\nauthor a <a@example.invalid> 1 +99999\ncommitter a <a@example.invalid> 1 +0000\n\nlegacy\n"
    );
    let path = state.root.path().join("legacy-commit");
    fs::write(&path, commit).unwrap();
    let path = path.to_str().unwrap();
    let legacy = git(
        &state.work(),
        &["hash-object", "-t", "commit", "-w", "--literally", path],
    );
    git(&state.work(), &["update-ref", "HEAD", &legacy]);

    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = Running(
        wrap(&state, &api, "legacy", "10")
            .args(shell(&mark_started()))
            .spawn()
            .unwrap(),
    );

    assert!(wrapper.wait().success());
    requests.join().unwrap();
    assert!(started(&state, "legacy"));
}
