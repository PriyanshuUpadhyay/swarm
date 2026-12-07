use super::*;

/// Run the wrapper of `run` with `script` as the agent's command and `env` in flow-wrap's start
/// environment, and wait for it. Every run publishes with the fixed push.
pub(super) fn publish_run(
    state: &State,
    run: &str,
    script: &str,
    env: &[(&str, &str)],
) -> (ExitStatus, Vec<Request>) {
    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = wrap(state, &api, run, "20");
    wrapper.envs(env.iter().copied());
    let mut wrapper = Running(wrapper.args(shell_out(script)).spawn().unwrap());

    let status = wrapper.wait();
    (status, requests.join().unwrap())
}

/// The refs of the remote, one `<name> <commit>` per line.
pub(super) fn remote_refs(state: &State) -> String {
    git(
        &state.remote(),
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    )
}

#[test]
fn agent_cannot_change_what_publish_runs() {
    let state = State::configured();
    let work = state.work();

    // Hooks in the trusted clone: neither the fetch nor the push may run one. git runs
    // reference-transaction at each ref change, also the fetch's; the push skips pre-push with
    // --no-verify too. The mark is in the trusted clone, where the push may write.
    let ran = work.join("hook-ran");
    for hook in ["pre-push", "reference-transaction"] {
        common::executable(
            &work.join(".git/hooks").join(hook),
            &format!("/usr/bin/touch {}", ran.display()),
        );
    }

    // Each write below would change what git runs on the agent's copy; the commit must still
    // work. `nested` is a repo of the agent's own with a filter that git would run.
    let filtered = work.join("filter-ran");
    let script = format!(
        "{CHECK}check hooks /bin/sh -c 'echo x > .git/hooks/pre-push'
check config /bin/sh -c 'echo x >> .git/config'
check info /bin/sh -c 'echo x > .git/info/attributes'
check commondir /bin/sh -c 'echo x > .git/commondir'
check module_config /bin/sh -c 'mkdir -p .git/modules/sub && echo x > .git/modules/sub/config'
check rename /bin/mv .git .git-old

check nested_case /bin/mkdir -p other/.GIT
check nested /bin/sh -c 'PATH=/usr/bin:/bin; git init -q sub && cd sub &&
  git config filter.x.clean \"/usr/bin/touch {filtered}; cat\" &&
  echo \"a.txt filter=x\" > .gitattributes && echo a > a.txt && git add . &&
  git -c user.name=a -c user.email=a@example.invalid commit -q -m sub &&
  cd .. && git add sub && echo b > sub/a.txt'
check commit {COMMIT_WORK} --no-verify",
        filtered = filtered.display()
    );

    let (status, _) = publish_run(&state, "git", &script, &[]);
    assert!(status.success());

    let probe = agent_pairs(&state, "git", "probe.txt");
    for denied in [
        "hooks",
        "config",
        "info",
        "commondir",
        "module_config",
        "rename",
        "nested_case",
        "nested",
    ] {
        assert_ne!(probe[denied], "0", "{denied} was writable");
    }

    assert_eq!(probe["commit"], "0");
    assert!(!ran.exists(), "the push ran a repo hook");
    assert!(!filtered.exists(), "a nested repo's filter ran");
}

/// The agent's program that git would run with the push's login. It marks the trusted clone,
/// where only the publish step may write, and the owner home, where only a program outside any
/// box may write.
fn evil(state: &State) -> String {
    format!(
        "#!/bin/sh\necho \"ran $GH_TOKEN\" > {}; /usr/bin/touch {}\n",
        state.work().join("evil-ran").display(),
        state.owner().join("evil-outside").display()
    )
}

#[test]
fn agent_programs_never_run_outside_the_box() {
    let identity = "-c user.name=a -c user.email=a@example.invalid";

    // The agent breaks .git/HEAD, so git would take the work folder itself as the repo, and
    // plants a config there that names its program; or it makes a repo in its home and moves it
    // in, which no write to a `.git` path does.
    let cases = [
        (
            "broken-head",
            "printf garbage > .git/HEAD && mkdir -p objects refs/heads &&
             printf 'ref: refs/heads/main\\n' > HEAD &&
             printf '[core]\\n\\trepositoryformatversion = 0\\n\\tbare = false\\n\\tworktree = %s\\n\\tfsmonitor = %s/evil.sh\\n[commit]\\n\\tgpgsign = true\\n[gpg]\\n\\tprogram = %s/evil.sh\\n' \"$PWD\" \"$PWD\" \"$PWD\" > config"
                .to_owned(),
        ),
        (
            "nested-rename",
            format!(
                "/usr/bin/git init -q \"$HOME/sub\" &&
                 /usr/bin/git -C \"$HOME/sub\" {identity} commit -q --allow-empty -m sub &&
                 /usr/bin/git -C \"$HOME/sub\" config core.fsmonitor \"$PWD/evil.sh\" &&
                 mv \"$HOME/sub\" sub && /usr/bin/git add sub && {COMMIT_WORK}"
            ),
        ),
    ];

    for (run, attack) in cases {
        let state = State::configured();
        commit_file(&state, "evil.sh", &evil(&state));
        let script = format!("chmod 700 evil.sh && {attack}");
        let token = [("GH_TOKEN", "fixture-GH_TOKEN")];
        publish_run(&state, run, &script, &token);

        assert!(
            !state.work().join("evil-ran").exists(),
            "{run}: ran in publish"
        );
        assert!(
            !state.owner().join("evil-outside").exists(),
            "{run}: ran unboxed"
        );
    }
}

#[test]
fn object_that_fails_the_check_stops_the_fetch() {
    let state = State::configured();
    // A commit with no valid author, which git's object check refuses.
    let script = "tree=$(/usr/bin/git write-tree) &&
        bad=$(printf 'tree %s\\nauthor bad\\ncommitter bad\\n\\nbad\\n' \"$tree\" |
          /usr/bin/git hash-object -t commit -w --literally --stdin) &&
        /usr/bin/git update-ref HEAD \"$bad\"";

    let (status, requests) = publish_run(&state, "bad-object", script, &[]);

    assert!(!status.success());
    assert_settlement(requests, issue::BLOCKED);
    let refs = git(&state.work(), &["for-each-ref", "refs/flow"]);
    assert_eq!(refs, "", "the fetch took a refused object");
    assert_eq!(remote_refs(&state), "");
}

#[test]
fn uncommitted_work_is_committed_and_pushed_but_the_trusted_clone_is_unchanged() {
    let state = State::configured();
    commit_file(&state, "notes.txt", "trusted\n");
    let before = git(&state.work(), &["rev-parse", "HEAD"]);

    // The agent changes a file and makes no commit.
    let script = format!(
        "{CHECK}check trusted_write /usr/bin/touch {}/agent-was-here
echo agent > notes.txt",
        state.work().display()
    );
    let (status, requests) = publish_run(&state, "unchanged", &script, &[]);
    assert!(status.success());
    assert_settlement(requests, issue::DONE);

    assert_ne!(
        agent_pairs(&state, "unchanged", "probe.txt")["trusted_write"],
        "0"
    );
    assert_eq!(
        fs::read_to_string(state.work().join("notes.txt")).unwrap(),
        "trusted\n"
    );
    assert_eq!(git(&state.work(), &["rev-parse", "HEAD"]), before);

    // The bundle step committed the change with swarm's identity, and the push sent it.
    let pushed = "refs/heads/flow/unchanged";
    assert_eq!(
        git(&state.remote(), &["show", &format!("{pushed}:notes.txt")]),
        "agent"
    );
    assert_eq!(
        git(
            &state.remote(),
            &["log", "-1", "--format=%an <%ae>", pushed]
        ),
        "swarm flow <flow@swarm.invalid>"
    );
}

#[test]
fn failed_bundle_settles_blocked_with_the_git_error() {
    // A broken HEAD; and a history that no longer holds the base commit, so git cannot list
    // the new commits: neither is "nothing to publish", which would drop the agent's work. And
    // a clean filter that fails with ESC and a line break in git's error, which must not reach
    // the owner's terminal or the Needs-you text as they are.
    let orphan = format!("/usr/bin/git checkout -q --orphan fresh && echo new > new.txt &&
        /usr/bin/git add new.txt && {COMMIT_WORK} &&
        /usr/bin/git for-each-ref --format='%(refname)' refs/heads refs/remotes |
          /usr/bin/grep -v '^refs/heads/fresh$' | while read -r ref; do /usr/bin/git update-ref --no-deref -d \"$ref\"; done &&
        /usr/bin/git reflog expire --expire=now --all && /usr/bin/git gc -q --prune=now");

    for (run, script) in [
        (
            "no-bundle",
            format!("{COMMIT_WORK} && printf garbage > .git/HEAD"),
        ),
        ("no-base", orphan),
        (
            "bad-filter",
            r#"printf '#!/bin/sh\nprintf "\\033[2Kfake line\\n" >&2\nexit 1\n' > "$HOME/bad.sh" &&
chmod 700 "$HOME/bad.sh" &&
printf '[filter "bad"]\n\tclean = %s/bad.sh\n\trequired = true\n' "$HOME" > "$HOME/.gitconfig" &&
echo '*.txt filter=bad' > .gitattributes && echo work > work.txt"#
                .to_owned(),
        ),
    ] {
        let state = State::configured();
        let (status, requests) = publish_run(&state, run, &script, &[]);

        assert!(!status.success(), "{run}");
        assert_settlement(requests, issue::BLOCKED);
        let cause = settled_run(&state, run)["settled"]["cause"].clone();
        let cause = cause.as_str().unwrap();
        assert!(cause.contains("fatal:"), "{run}: {cause}");
        assert!(!cause.chars().any(char::is_control), "{run}: {cause:?}");
        assert_eq!(remote_refs(&state), "");
    }
}

#[test]
fn fixed_push_writes_only_the_run_branch() {
    let state = State::configured();
    // The owner's own git config would send the push to a dead address; the push reads none.
    let config = "[url \"git://127.0.0.1:1/\"]\n\tinsteadOf = https://github.com/\n";
    fs::write(state.owner().join(".gitconfig"), config).unwrap();
    let main = git(&state.work(), &["rev-parse", "HEAD"]);
    git(
        &state.work(),
        &["push", "-q", "origin", "HEAD:refs/heads/main"],
    );

    let script =
        format!("echo change > change.txt && /usr/bin/git add change.txt && {COMMIT_WORK}");
    let (status, requests) = publish_run(&state, "pushed", &script, &[]);
    assert!(status.success());
    assert_settlement(requests, issue::DONE);

    let pushed = git(&state.work(), &["rev-parse", "refs/flow/pushed"]);
    assert_eq!(
        remote_refs(&state),
        format!("refs/heads/flow/pushed {pushed}\nrefs/heads/main {main}")
    );
}

#[test]
fn bundle_step_processes_are_gone_before_the_push() {
    let state = State::configured();
    // An fsmonitor hook that leaves a process in $HOME, and then fails, so git scans the work
    // folder itself.
    let monitor = format!("#!/bin/sh\n{}\nexit 1\n", leave_a_process("$ENV{HOME}"));
    commit_file(&state, "monitor.sh", &monitor);
    // A remote that never answers holds the push while the test looks.
    let hold = state.hold_remote();

    // The agent's own git config runs its hook in the bundle step's `git add`, in the box.
    let script = "/bin/cp monitor.sh \"$HOME/monitor.sh\" && /bin/chmod 700 \"$HOME/monitor.sh\" &&
/usr/bin/git config --global core.fsmonitor \"$HOME/monitor.sh\" && echo work > work.txt";
    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = Running(
        wrap(&state, &api, "monitor", "20")
            .args(shell(script))
            .spawn()
            .unwrap(),
    );

    let connection = until(Instant::now() + PUSH_WAIT, || hold.accept().ok());
    let home = runfile::agent_home(&runfile::home(state.path(), "monitor").unwrap());
    let pid = fs::read_to_string(home.join(LEFT_PID)).unwrap();
    let left = group::identity(pid.trim().parse().unwrap()).unwrap();

    drop(connection);
    drop(hold);
    wrapper.wait();
    requests.join().unwrap();
    if let Some(left) = left {
        fail_alive(
            left,
            "a process that the bundle step left was alive during the push",
        );
    }
}

/// Write the start arguments and environment of the process `$ARGV[0]`, one per line, as any
/// process of the owner can read them (sysctl KERN_PROCARGS2, which Seatbelt does not check).
const START_ENV: &str = r#"
my ($CTL_KERN, $KERN_PROCARGS2, $SYS_SYSCTL) = (1, 49, 202);
my $name = pack('i3', $CTL_KERN, $KERN_PROCARGS2, $ARGV[0]);
my $buffer = "\0" x (1 << 20);
my $size = pack('Q', length $buffer);
syscall($SYS_SYSCTL, $name, 3, $buffer, $size, 0, 0) == 0 or exit 0;
print join("\n", split(/\0+/, substr($buffer, 0, unpack('Q', $size)))), "\n";
"#;

/// A process in the agent profile, with scratch folders for its own places.
fn in_agent_profile(state: &State) -> Command {
    use paperclip_flow::sandbox::{AGENT_PROFILE, AgentPlaces, agent_params, base_params};
    let scratch = state.root.path().join("reader");
    fs::create_dir_all(&scratch).unwrap();
    let scratch = fs::canonicalize(scratch).unwrap();
    let owner = fs::canonicalize(state.owner()).unwrap();

    let (rustup, mise) = (owner.join(".rustup"), owner.join(".local/share/mise"));
    let base = base_params(&owner, &rustup, &mise, 1);
    let own = agent_params(&AgentPlaces {
        work: &scratch,
        home: &scratch,
        tmp: &scratch,
        login: None,
        marker: &runfile::box_marker(&scratch),
        proxy: 1,
    });

    let mut reader = Command::new("/usr/bin/sandbox-exec");
    reader.args(["-p", AGENT_PROFILE]);
    for (name, value) in base.into_iter().chain(own) {
        let mut param = std::ffi::OsString::from(format!("{name}="));
        param.push(value);
        reader.arg("-D").arg(param);
    }
    reader.arg("--");
    reader
}

/// What a process in the agent profile reads of the start arguments and environments of the
/// members of the run's recorded group.
pub(super) fn read_group_start(state: &State, run: &str) -> String {
    let path = runfile::path(state.path(), run).unwrap();
    let record = runfile::RunFile::read(&path).unwrap();
    let members = group::members(record.pgid).unwrap().known;
    assert!(!members.is_empty());

    let mut read = String::new();
    for member in members {
        let output = in_agent_profile(state)
            .args(["/usr/bin/perl", "-e", START_ENV, &member.pid.to_string()])
            .output()
            .unwrap();
        read.push_str(&String::from_utf8_lossy(&output.stdout));
    }
    read
}

#[test]
fn stop_during_the_bundle_step_pushes_nothing() {
    let state = State::configured();
    // A clean filter in the agent's git config holds the bundle step's `git add`, so the test
    // reads the step's start while it runs, and then stops flow-wrap.
    let script = r#"printf '#!/bin/sh\ntouch "%s/bundling"\nsleep 5\ncat\n' "$HOME" > "$HOME/slow.sh" &&
chmod 700 "$HOME/slow.sh" &&
printf '[filter "slow"]\n\tclean = %s/slow.sh\n' "$HOME" > "$HOME/.gitconfig" &&
echo '*.txt filter=slow' > .gitattributes && echo work > work.txt"#;

    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = wrap(&state, &api, "stop-bundle", "20");
    // The agent is claude, so its environment holds the claude token and the run's key.
    let pick = [Some("sid"), Some(agent_login::SERVICE)];
    agent_login::claude_pick(&state, &mut wrapper, 3600, "", pick);
    let mut wrapper = Running(wrapper.args(shell(script)).spawn().unwrap());

    let home = runfile::home(state.path(), "stop-bundle").unwrap();
    let bundling = home.join("home/bundling");
    until(Instant::now() + Duration::from_secs(10), || {
        bundling.exists().then_some(())
    });

    // No process of the bundle step starts with a secret of the agent's.
    let read = read_group_start(&state, "stop-bundle");
    assert!(
        read.contains("bundle"),
        "the read missed the bundle step: {read}"
    );
    let key = format!("test-{}-stop-bundle", std::process::id());
    for secret in [agent_login::TOKEN, key.as_str()] {
        assert!(!read.contains(secret), "{secret} is readable: {read}");
    }

    // SAFETY: kill sends a signal to the wrapper that this test started.
    unsafe { libc::kill(wrapper.0.id() as i32, libc::SIGTERM) };

    assert!(!wrapper.wait().success());
    requests.join().unwrap();
    let settled = settled_run(&state, "stop-bundle")["settled"].clone();
    assert!(settled["publish_result"].is_null(), "{settled}");
    assert_eq!(remote_refs(&state), "");
    let taken = git(&state.work(), &["for-each-ref", "refs/flow/"]);
    assert_eq!(taken, "", "{settled}");
}

#[test]
fn agent_processes_are_gone_before_the_bundle_step() {
    let state = State::configured();
    // Two processes that the agent leaves behind mark its home after 1 s: one in the command's
    // group, and one that left it with setsid. The bundle step's clean filter waits 3 s and then
    // writes into the commit whether a mark exists.
    let script = r#"printf '#!/bin/sh\ncat\nsleep 3\nls "%s" | grep -q late && echo LATE\nexit 0\n' "$HOME" > "$HOME/mark.sh" &&
chmod 700 "$HOME/mark.sh" &&
printf '[filter "mark"]\n\tclean = %s/mark.sh\n' "$HOME" > "$HOME/.gitconfig" &&
echo '*.txt filter=mark' > .gitattributes && echo work > work.txt
(/bin/sleep 1; /usr/bin/touch "$HOME/late-group") > /dev/null 2>&1 &
/usr/bin/perl -MPOSIX -e 'exit if fork; POSIX::setsid(); sleep 1; open my $f, ">", "$ENV{HOME}/late-session"' > /dev/null 2>&1 &
/bin/sleep 0.2"#;

    let (status, requests) = publish_run(&state, "left-behind", script, &[]);

    assert!(status.success());
    assert_settlement(requests, issue::DONE);
    let stored = git(&state.work(), &["show", "refs/flow/left-behind:work.txt"]);
    assert_eq!(stored, "work");
}
