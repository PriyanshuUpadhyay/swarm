//! The agent's work folder is flow-wrap's copy of the trusted clone in the run folder, which the
//! settled run removes. These helpers reach the copy while the agent runs, and keep what the
//! agent wrote on its stdout for after.

use super::*;

/// A commit in the agent's copy, so the run has work to publish.
pub(super) const COMMIT_WORK: &str = "/usr/bin/git -c user.name=agent -c user.email=agent@example.invalid commit -q --allow-empty -m work";

/// Add a file to the trusted clone and commit it, so the agent's copy holds it.
pub(super) fn commit_file(state: &State, name: &str, content: &str) {
    paperclip_flow::scratch_git::commit_file(&state.work(), name, content.as_bytes()).unwrap();
}

/// A probe line is `<check> <exit code>`, so the test reads results, not wording.
pub(super) const CHECK: &str =
    "check() { name=$1; shift; \"$@\" >/dev/null 2>&1; echo \"$name $?\" >> probe.txt; }\n";

/// `shell`, and then each `*.txt` file that the script left in its work folder goes to its
/// stdout, which the test keeps: the agent's work folder is a copy that the settled run removes.
pub(super) fn shell_out(script: &str) -> [String; 4] {
    shell(&format!(
        "(\n{script}\n); rc=$?; for f in *.txt; do [ -f \"$f\" ] && printf '\\n==> %s\\n' \"$f\" && cat \"$f\"; done; exit $rc"
    ))
    .map(str::to_owned)
}

/// The stdout of the wrapper of `run`, where `shell_out` writes the agent's files.
pub(super) fn agent_out(state: &State, run: &str) -> PathBuf {
    state.root.path().join(format!("{run}.out"))
}

/// The file `name` that the agent's script of `run` left, as `shell_out` wrote it.
pub(super) fn agent_file(state: &State, run: &str, name: &str) -> String {
    let out = fs::read_to_string(agent_out(state, run)).unwrap();
    let start = format!("\n==> {name}\n");
    let at = out
        .find(&start)
        .unwrap_or_else(|| panic!("{name} missing: {out}"))
        + start.len();
    let file = &out[at..];
    file[..file.find("\n==> ").unwrap_or(file.len())].to_owned()
}

/// Lines of `NAME=value` or `name value` in the agent's file `name`.
pub(super) fn agent_pairs(
    state: &State,
    run: &str,
    name: &str,
) -> std::collections::BTreeMap<String, String> {
    pairs(&agent_file(state, run, name))
}

/// The file where `leave_a_process` writes the PID of the process that it left.
pub(super) const LEFT_PID: &str = "left.pid";

/// A script line that leaves a process in the agent's box that left its session (setsid), as
/// the group stop cannot reach it, and that writes its PID to LEFT_PID in `dir`, a folder as a
/// perl string names it, once it has left.
pub(super) fn leave_a_process(dir: &str) -> String {
    format!(
        "/usr/bin/perl -MPOSIX -e 'exit if fork; POSIX::setsid();
open my $f, \">\", \"{dir}/left.tmp\"; print $f $$; close $f; rename \"{dir}/left.tmp\", \"{dir}/{LEFT_PID}\";
sleep 30' < /dev/null > /dev/null 2>&1"
    )
}

/// The process that `leave_a_process(".")` left in the box of `run`, once it has left its
/// session.
pub(super) fn left_process(state: &State, run: &str) -> group::Member {
    let file = copy(state, run).join(LEFT_PID);
    until(Instant::now() + WAIT, || {
        let pid = fs::read_to_string(&file).ok()?.trim().parse().ok()?;
        group::identity(pid).unwrap()
    })
}

/// Assert that `member` is gone within a second.
pub(super) fn assert_box_empty(member: group::Member) {
    let end = Instant::now() + Duration::from_secs(1);
    while group::identity(member.pid).unwrap() == Some(member) {
        if Instant::now() > end {
            fail_alive(member, "a process of the agent's box outlived its run");
        }
        thread::sleep(Duration::from_millis(10));
    }
}

/// Kill `member`, a process of the box that outlived its step, and fail with `cause`.
pub(super) fn fail_alive(member: group::Member, cause: &str) -> ! {
    // SAFETY: signal only the process whose start marker the test recorded.
    unsafe { libc::kill(member.pid, libc::SIGKILL) };
    panic!("{cause}");
}

/// The command marks its start in its work folder, for a test that waits on the running agent,
/// and on its stdout, which the test keeps after the run folder is gone.
pub(super) fn mark_started() -> String {
    format!("touch {STARTED} && echo {STARTED}")
}

/// Whether the command of `run` marked its start.
pub(super) fn started(state: &State, run: &str) -> bool {
    fs::read_to_string(agent_out(state, run))
        .is_ok_and(|out| out.lines().any(|line| line == STARTED))
}

/// Wait until the agent's command has marked its start in the work folder.
pub(super) fn wait_started(state: &State, run: &str) {
    let started = copy(state, run).join(STARTED);
    until(Instant::now() + WAIT, || started.exists().then_some(()));
}

/// The agent's work folder: flow-wrap's copy of the trusted clone in the run folder.
pub(super) fn copy(state: &State, run: &str) -> PathBuf {
    runfile::home_copy(&runfile::home(state.path(), run).unwrap())
}
