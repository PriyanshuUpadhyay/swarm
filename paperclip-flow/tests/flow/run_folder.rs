use super::*;

#[test]
fn stop_signal_settles_the_run_and_removes_its_folder() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);

    // A read-only folder in the agent home, as a Go module cache makes, must not keep the folder.
    let script = format!(
        "mkdir -p \"$HOME/mod/pkg\" && chmod 555 \"$HOME/mod\" && {}; exec /bin/sleep 30",
        mark_started()
    );

    let mut wrapper = Running(
        wrap(&state, &api, "term", "30")
            .args(shell(&script))
            .spawn()
            .unwrap(),
    );
    wait_started(&state, "term");

    // Paperclip ends a run that hits its timeout with SIGTERM.
    // SAFETY: kill sends a signal to the wrapper that this test started.
    unsafe { libc::kill(wrapper.0.id() as i32, libc::SIGTERM) };
    assert_eq!(wrapper.wait().code(), Some(1));

    assert_settlement(requests.join().unwrap(), issue::BLOCKED);
    assert_eq!(settled_run(&state, "term")["settled"]["outcome"], "blocked");
    assert!(!runfile::home(state.path(), "term").unwrap().exists());
}

#[test]
fn run_folder_removal_clears_flags() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);

    // A user-immutable file (`chflags uchg`) must not keep the run folder.
    let script = "mkdir \"$HOME/d\" && touch \"$HOME/d/f\" && /usr/bin/chflags uchg \"$HOME/d/f\"";
    let mut wrapper = Running(
        wrap(&state, &api, "flagged", "10")
            .args(shell(script))
            .spawn()
            .unwrap(),
    );
    assert!(wrapper.wait().success());
    requests.join().unwrap();

    assert_run_folder_gone(&state, "flagged");
}

#[test]
fn run_folder_removal_follows_no_link() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let state = State::new();
    let target = state.owner().join("target");
    fs::create_dir_all(target.join("inner")).unwrap();
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let modes = [mode(&target), mode(&target.join("inner"))];

    // A process that outlives every sweep, here a thread of the test, swaps the folders in the
    // agent's home for links to an owner folder once the removal has reached it: the removal
    // first gives each entry owner rights.
    let home = runfile::home(state.path(), "swapped").unwrap();
    let agent_home = runfile::agent_home(&home);
    for index in 0..3000 {
        fs::create_dir_all(agent_home.join(format!("s{index}"))).unwrap();
    }
    let names: Vec<_> = fs::read_dir(&agent_home)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    fs::set_permissions(&agent_home, fs::Permissions::from_mode(0o500)).unwrap();

    let (watched, linked) = (agent_home.clone(), target.clone());
    let swapper = thread::spawn(move || {
        let end = Instant::now() + WAIT;
        while fs::metadata(&watched).unwrap().permissions().mode() & 0o777 != 0o700 {
            assert!(Instant::now() < end, "the removal did not start");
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
fn run_folder_removal_clears_acls() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);

    // The agent profile allows `chmod +a`: an ACL that denies the delete keeps a file, and one that
    // denies adding and deleting entries keeps a folder's contents.
    let script = "mkdir -p \"$HOME/d\" && touch \"$HOME/d/f\" &&
        chmod +a 'everyone deny delete,writeattr,writesecurity,chown' \"$HOME/d/f\" &&
        chmod +a 'everyone deny delete,delete_child,add_file,add_subdirectory' \"$HOME/d\" &&
        ! rm -f \"$HOME/d/f\" 2>/dev/null";
    let mut wrapper = Running(
        wrap(&state, &api, "acl", "10")
            .args(shell(script))
            .spawn()
            .unwrap(),
    );
    assert!(wrapper.wait().success());
    requests.join().unwrap();

    assert_run_folder_gone(&state, "acl");
}

#[test]
fn run_folder_removal_holds_one_folder_open() {
    use std::os::unix::process::CommandExt;
    const DESCRIPTORS: libc::rlim_t = 64;
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);

    // A chain of folders deeper than flow-wrap's descriptor limit, as one agent command can make.
    let script =
        "cd \"$HOME\" && i=0 && while [ $i -lt 300 ]; do mkdir d && cd d && i=$((i+1)); done";
    let mut wrapper = wrap(&state, &api, "deep", "20");

    // SAFETY: the child only calls setrlimit, which is async-signal-safe, before it starts.
    unsafe {
        wrapper.pre_exec(|| {
            let limit = libc::rlimit {
                rlim_cur: DESCRIPTORS,
                rlim_max: DESCRIPTORS,
            };
            match libc::setrlimit(libc::RLIMIT_NOFILE, &limit) {
                0 => Ok(()),
                _ => Err(std::io::Error::last_os_error()),
            }
        });
    }

    let mut wrapper = Running(wrapper.args(shell(script)).spawn().unwrap());
    assert!(wrapper.wait().success());
    requests.join().unwrap();

    assert_run_folder_gone(&state, "deep");
}

#[test]
fn watchdog_reports_a_run_folder_it_cannot_remove_once() {
    use std::os::unix::ffi::OsStrExt;
    let state = State::configured();
    let homes = runfile::homes(state.path());
    fs::create_dir_all(homes.join("stuck")).unwrap();
    fs::create_dir_all(runfile::dir(state.path())).unwrap();
    // An immutable parent folder: the run folder in it cannot be removed.
    let homes_c = std::ffi::CString::new(homes.as_os_str().as_bytes()).unwrap();
    // SAFETY: chflags reads a path that lives across the call.
    assert_eq!(
        unsafe { libc::chflags(homes_c.as_ptr(), libc::UF_IMMUTABLE) },
        0
    );

    let mut ticks = Running(
        watchdog(&state)
            .args([cli::RUN, cli::TICK_SECS, "1"])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap(),
    );

    thread::sleep(Duration::from_millis(3500));
    ticks.0.kill().unwrap();
    ticks.0.wait().unwrap();

    let mut output = String::new();
    ticks
        .0
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut output)
        .unwrap();

    // SAFETY: as above; the scratch folder must be removable again.
    assert_eq!(unsafe { libc::chflags(homes_c.as_ptr(), 0) }, 0);
    let reports = output
        .matches("could not remove the run folder of stuck")
        .count();
    assert_eq!(reports, 1, "{output}");
}

#[test]
fn watchdog_reports_its_check_when_the_run_folders_cannot_be_read() {
    let state = State::configured();
    fs::write(runfile::homes(state.path()), "not a folder").unwrap();
    let check = state.path().join("watchdog.json");

    let mut once = Running(watchdog(&state).arg(cli::ONCE).spawn().unwrap());
    assert!(!once.wait().success());
    assert!(check.is_file(), "a failed sweep hid the watchdog's check");
}

#[test]
fn watchdog_leaves_the_run_folder_of_a_start_in_progress() {
    let state = State::new();
    fs::create_dir_all(runfile::dir(state.path())).unwrap();
    let home = runfile::home(state.path(), "starting").unwrap();
    fs::create_dir_all(home.join("home")).unwrap();

    // A start makes the run folder before it holds the folder's own lock, and holds the run's
    // start lock all that time.
    let deadline = Instant::now() + WAIT;
    let start = runfile::start_lock(state.path(), "starting", deadline).unwrap();
    watchdog_once(&state);
    assert!(home.exists(), "the watchdog removed the folder of a start");

    drop(start);
    watchdog_once(&state);
    assert_run_folder_gone(&state, "starting");
}

#[test]
fn watchdog_removes_a_run_folder_wider_than_one_read() {
    let state = State::new();
    fs::create_dir_all(runfile::dir(state.path())).unwrap();
    let home = runfile::home(state.path(), "wide").unwrap();
    let deep = home.join("home/a/b");
    fs::create_dir_all(&deep).unwrap();

    // The removal reads at most 256 names of a folder at a time, so the agent's entry count
    // does not set its memory.
    for (dir, count) in [(home.join("home"), 600), (deep, 300)] {
        for i in 0..count {
            fs::write(dir.join(format!("f{i}")), "").unwrap();
        }
    }

    watchdog_once(&state);
    assert_run_folder_gone(&state, "wide");
}

#[test]
fn a_run_folder_that_cannot_be_opened_counts_as_held() {
    use std::os::unix::fs::PermissionsExt;
    let state = State::new();
    let home = runfile::home(state.path(), "closed").unwrap();
    drop(runfile::make_home(&home).unwrap());
    assert!(!runfile::home_is_held(&home));

    // flow-watchdog removes a folder that no live wrapper holds; one that it cannot open may be.
    fs::set_permissions(&home, fs::Permissions::from_mode(0o000)).unwrap();
    let held = runfile::home_is_held(&home);
    fs::set_permissions(&home, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(held);
}
