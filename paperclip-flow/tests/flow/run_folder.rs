use super::*;

#[test]
fn run_folder_removal_follows_no_link() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let state = State::new();
    let target = state.owner().join("target");
    fs::create_dir_all(target.join("inner")).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let modes = [mode(&target), mode(&target.join("inner"))];

    // The agent leaves a link to an owner folder in its home. A process that outlives every
    // sweep, here a thread of the test, also swaps the folders in the agent's home for such
    // links once the removal has reached it: the removal first gives each entry owner rights.
    let home = runfile::home(state.path(), "swapped").unwrap();
    let agent_home = runfile::agent_home(&home);
    for index in 0..3000 {
        fs::create_dir_all(agent_home.join(format!("s{index}"))).unwrap();
    }
    symlink(&target, agent_home.join("link")).unwrap();

    let names: Vec<_> = fs::read_dir(&agent_home)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    fs::set_permissions(&agent_home, fs::Permissions::from_mode(0o500)).unwrap();

    let (watched, linked) = (agent_home.clone(), target.clone());
    let swapper = thread::spawn(move || {
        // The removal may end before this thread sees it start; then only the left link is
        // tested. The deadline is a hang guard.
        let end = Instant::now() + WAIT;
        loop {
            match fs::metadata(&watched) {
                Ok(meta) if meta.permissions().mode() & 0o777 == 0o700 => break,
                Ok(_) if Instant::now() < end => {}
                _ => return,
            }
        }

        for name in names.iter().rev() {
            if fs::remove_dir(name).is_ok() {
                let _ = symlink(&linked, name);
            }
        }
    });

    let removed = runfile::remove_home(&home);
    swapper.join().unwrap();
    let _ = runfile::remove_home(&home);

    assert!(
        target.join("inner").is_dir(),
        "the removal followed a link: {removed:?}"
    );
    assert_eq!(
        [mode(&target), mode(&target.join("inner"))],
        modes,
        "the removal changed an owner folder through a link"
    );
}

#[test]
fn run_folder_removal_leaves_a_hard_linked_file_unchanged() {
    use std::os::unix::fs::PermissionsExt;
    let state = State::new();
    let owner_file = state.owner().join("owner-file");
    fs::write(&owner_file, "owner").unwrap();
    fs::set_permissions(&owner_file, fs::Permissions::from_mode(0o644)).unwrap();

    // The agent links an owner file that it may read into its home.
    let home = runfile::home(state.path(), "hard-link").unwrap();
    let agent_home = runfile::agent_home(&home);
    fs::create_dir_all(&agent_home).unwrap();
    fs::hard_link(&owner_file, agent_home.join("link")).unwrap();

    runfile::remove_home(&home).unwrap();

    assert!(!home.exists());
    let mode = fs::metadata(&owner_file).unwrap().permissions().mode() & 0o777;
    assert_eq!(
        mode, 0o644,
        "the removal changed an owner file through a hard link"
    );
}

#[test]
fn agent_pass_removes_its_own_hard_linked_immutable_file() {
    let state = State::new();
    let home = runfile::home(state.path(), "own-link").unwrap();
    let agent_home = runfile::agent_home(&home);
    fs::create_dir_all(&agent_home).unwrap();

    // The agent gives one of its own files a second name and makes it user-immutable.
    let file = agent_home.join("a");
    fs::write(&file, "agent").unwrap();
    fs::hard_link(&file, agent_home.join("b")).unwrap();
    let flagged = Command::new("/usr/bin/chflags")
        .arg("uchg")
        .arg(&file)
        .status()
        .unwrap();
    assert!(flagged.success());

    // The agent pass, then the owner pass, as agent_user::remove_run_folder runs them.
    let removed = runfile::empty_folder(&agent_home).and_then(|()| runfile::remove_home(&home));
    if home.exists() {
        let _ = Command::new("/usr/bin/chflags")
            .args(["-R", "nouchg"])
            .arg(&home)
            .status();
    }

    assert!(
        removed.is_ok() && !home.exists(),
        "the agent's own file blocked the removal: {removed:?}"
    );
}
