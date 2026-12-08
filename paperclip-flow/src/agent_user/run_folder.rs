//! The ops on one run folder: the agent side's `sweep` and `remove`, the run folder check that
//! limits them, and the removal of a run folder with its owner fallback.

use super::*;

/// How long one sweep may take: sudo's start and group::stop_boxed. A kill switch holds the run's
/// lock for a sweep and a group stop, so a run's lock waits longer than both (runfile.rs asserts
/// it for RUN_LOCK_WAIT).
pub(crate) const SWEEP_LIMIT: Duration = Duration::from_secs(15);
/// The agent may leave a large tree, such as `node_modules`.
const REMOVE_LIMIT: Duration = Duration::from_secs(600);
/// What a run's box marker records: the user its box runs as. A marker from before Phase 1c is
/// empty.
const MARKER_AGENT: &[u8] = b"box-user agent\n";
const MARKER_OWNER: &[u8] = b"box-user owner\n";

/// Stop every process of the run's box, as the agent user.
pub fn sweep(run: &Path) -> io::Result<()> {
    on_agent_side(RunOp::Sweep, run, SWEEP_LIMIT)
}

/// Empty the run's `home`, `tmp` and `work` as the agent user, so the owner's
/// `runfile::remove_home` can remove the rest: the owner cannot empty a folder that the agent
/// made.
fn remove(run: &Path) -> io::Result<()> {
    on_agent_side(RunOp::Remove, run, REMOVE_LIMIT)
}

/// The box marker's text for a new run folder: whether a box of the agent user may run in it.
/// With the feature, the agent side runs as the owner.
pub fn box_marker_text(agent: bool) -> &'static [u8] {
    if agent && !cfg!(feature = "same-user-agent") {
        MARKER_AGENT
    } else {
        MARKER_OWNER
    }
}

/// Remove a run folder: stop what is left of its box, let the agent side empty what the agent
/// user made, which the owner cannot, and then remove the rest as the owner. When sudo or the
/// agent side does not take the sweep, the owner stops the box only when it may stand in
/// (`owner_may_stand_in`); a failed agent pass is reported, and the owner pass then runs only
/// when the owner may stand in. Else, and when the sweep ran and failed, the folder and its box
/// marker stay, so that a later sweep can still find the box.
pub fn remove_run_folder(program: &str, run: &Path) -> io::Result<()> {
    match sweep(run) {
        Err(error) if not_taken(&error) && owner_may_stand_in(run)? => {
            eprintln!(
                "{program}: {error} for {}; the owner stops its box",
                run.display()
            );
            group::stop_boxed(run)?;
        }
        swept => swept?,
    }

    if let Err(error) = remove(run) {
        eprintln!(
            "{program}: the agent side could not empty the run folder {} ({error})",
            run.display()
        );
        if !owner_may_stand_in(run)? {
            return Err(error);
        }
    }
    runfile::remove_home(run)
}

/// Whether the owner may stop the box and remove a run folder alone after the agent side did not
/// take or finish a step: the folder has no box marker, or its marker records a box of the
/// owner. A marker with no record is from before Phase 1c only when the folder grants the agent
/// user nothing. Else the box may hold processes of the agent user, which the owner can neither
/// see nor stop, also one that wrote no file, and the box marker must stay so that a later sweep
/// finds them.
fn owner_may_stand_in(run: &Path) -> io::Result<bool> {
    let mut text = Vec::new();
    let marker = File::options()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(runfile::box_marker(run));
    match marker {
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(true),
        marker => marker?
            .take(MARKER_AGENT.len() as u64)
            .read_to_end(&mut text)?,
    };

    match text.as_slice() {
        MARKER_OWNER => Ok(true),
        b"" => Ok(!rights::grants_search(run)?),
        _ => Ok(false),
    }
}

/// The error of an agent-side step that did not run or did not finish: sudo refused it (no rule,
/// no agent user, no installed flow-wrap) or was stopped by a signal, the agent side refused its
/// user or the run folder, or the step ran past its limit. A step that ran and failed is a plain
/// error.
#[derive(Debug)]
struct NotTaken(String);

impl std::fmt::Display for NotTaken {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for NotTaken {}

/// Whether an error of `sweep` or `remove` says that the agent side did not take the step.
pub fn not_taken(error: &io::Error) -> bool {
    error.get_ref().is_some_and(|inner| inner.is::<NotTaken>())
}

fn on_agent_side(op: RunOp, run: &Path, limit: Duration) -> io::Result<()> {
    // The agent side takes only a plain absolute path, and a state folder may be given relative.
    let run = fs::canonicalize(run)?;
    if cfg!(feature = "same-user-agent") {
        return run_op(op, &run);
    }

    let argv = command(&own_home()?, Op::Run(op), Some(&run));
    let mut command = Command::new(&argv[0]);
    command.args(&argv[1..]).env_clear().current_dir("/");
    let name = Op::Run(op).name();
    let not_taken = |cause: String| Err(io::Error::other(NotTaken(cause)));
    // A step past its limit may have left the box running, so its folder stays for a retry.
    let deadline = Instant::now() + limit;
    let (status, output) = match group::output_and_errors_until(&mut command, deadline, MAX_OUTPUT)
    {
        Err(error) if error.kind() == io::ErrorKind::TimedOut => {
            return not_taken(format!(
                "the agent side did not finish the {name} in {} s",
                limit.as_secs()
            ));
        }
        output => output?,
    };

    let said = last_line(&output);
    match status.code() {
        Some(0) => Ok(()),
        Some(code) if code == i32::from(AGENT_OP_FAILED) => Err(io::Error::other(format!(
            "the agent side could not {name} the run folder: {said}"
        ))),
        Some(code) if code == i32::from(AGENT_REFUSED) => not_taken(format!(
            "the agent side refused the {name} (exit {code}): {said}"
        )),
        _ => not_taken(format!(
            "sudo did not run the agent side for the {name} ({status}): {said}"
        )),
    }
}

/// The most characters of the agent side's last line that an error keeps.
const MAX_SAID: usize = 200;

/// The last line that sudo or the agent side wrote, for the error text. No secret can be in it:
/// the step starts with an empty environment and only the run folder's path, sudo -n writes only
/// its own refusals, and the agent side writes only fixed causes with an OS error. Control
/// characters are replaced, so the line cannot change the log or terminal that shows it.
fn last_line(output: &[u8]) -> String {
    let text = String::from_utf8_lossy(output);
    let line = text.lines().rev().find(|line| !line.trim().is_empty());
    match line {
        Some(line) => line
            .trim()
            .chars()
            .take(MAX_SAID)
            .map(|char| if char.is_control() { '?' } else { char })
            .collect(),
        None => "no error text".to_owned(),
    }
}

/// A run folder for `sweep` and `remove`: an absolute path with no `.` or `..` part, in a `homes`
/// folder, that holds a box marker. The parts are read from the text, because `Path::components`
/// drops a `.` before any check could see it.
pub(super) fn checked_run(run: &Path) -> Result<PathBuf, &'static str> {
    let text = run.as_os_str().as_bytes();
    let plain = text
        .split(|&byte| byte == b'/')
        .all(|part| part != b"." && part != b"..");
    if !run.is_absolute() || !plain {
        return Err("the run folder is not a plain absolute path");
    }

    if run.parent().and_then(Path::file_name) != Some(OsStr::new("homes")) {
        return Err("the run folder is not in a homes folder");
    }

    match runfile::box_marker(run).symlink_metadata() {
        Ok(marker) if marker.is_file() => Ok(run.to_owned()),
        _ => Err("the run folder has no box marker"),
    }
}

pub(super) fn run_op(op: RunOp, run: &Path) -> io::Result<()> {
    match op {
        RunOp::Sweep => group::stop_boxed(run),
        RunOp::Remove => {
            let mut result = Ok(());
            for folder in runfile::agent_folders(run) {
                let emptied = runfile::empty_folder(&folder);
                if result.is_ok() {
                    result = emptied;
                }
            }
            result
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_folder_check_reads_dot_parts_from_the_text() {
        let base = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("agent-user-test-{}", std::process::id()));
        let run = base.join("homes/run");
        fs::create_dir_all(&run).unwrap();
        File::create(runfile::box_marker(&run)).unwrap();

        let checked = checked_run(&run);
        let with_dot = checked_run(&run.join("."));
        let inner_dot = checked_run(&base.join("homes/./run"));
        fs::remove_dir_all(&base).unwrap();

        assert_eq!(checked, Ok(run));
        assert!(with_dot.is_err());
        assert!(inner_dot.is_err());
    }

    #[test]
    fn run_folder_check_needs_a_homes_parent_and_a_box_marker() {
        let base = fs::canonicalize(std::env::temp_dir())
            .unwrap()
            .join(format!("agent-user-limit-{}", std::process::id()));
        let outside = base.join("other/run");
        let unmarked = base.join("homes/unmarked");
        fs::create_dir_all(&outside).unwrap();
        fs::create_dir_all(&unmarked).unwrap();
        File::create(runfile::box_marker(&outside)).unwrap();

        let not_in_homes = checked_run(&outside);
        let no_marker = checked_run(&unmarked);
        fs::remove_dir_all(&base).unwrap();

        assert_eq!(not_in_homes, Err("the run folder is not in a homes folder"));
        assert_eq!(no_marker, Err("the run folder has no box marker"));
    }

    #[test]
    fn error_text_keeps_the_last_line_bounded_and_without_control_characters() {
        let long = format!("sudo: first\nflow-wrap: {}\x1b[2J\n\n", "x".repeat(300));

        let said = last_line(long.as_bytes());

        assert!(said.starts_with("flow-wrap: xxx"));
        assert_eq!(said.chars().count(), MAX_SAID);
        assert_eq!(last_line(b"a\nremove failed (\x07)\n"), "remove failed (?)");
        assert_eq!(last_line(b""), "no error text");
    }

    #[test]
    fn owner_stands_in_only_for_a_box_of_the_owner() {
        let run = std::env::temp_dir().join(format!("agent-user-stand-in-{}", std::process::id()));
        fs::create_dir_all(&run).unwrap();
        let mut answers = vec![owner_may_stand_in(&run).ok()];
        for text in [MARKER_AGENT, MARKER_OWNER, b""] {
            fs::write(runfile::box_marker(&run), text).unwrap();
            answers.push(owner_may_stand_in(&run).ok());
        }
        fs::remove_dir_all(&run).unwrap();

        // No marker; a box of the agent user that left no file; a box of the owner; a marker
        // from before Phase 1c in a folder that grants the agent user nothing.
        assert_eq!(answers, [Some(true), Some(false), Some(true), Some(true)]);
    }
}
