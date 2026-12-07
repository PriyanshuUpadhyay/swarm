//! The bundle step: git in the agent profile commits what the agent left uncommitted and writes
//! a bundle of the copy's HEAD without the base (owner decision m13).

use super::*;

/// The bundle step's exit when the agent changed nothing.
const NOTHING_NEW: i32 = 3;
/// The bundle step, run by /bin/sh in the agent profile in the copy, with the base commit as
/// `$1` (empty for a repo with no commit), the commit message as `$2` and git's program as `$3`.
/// It commits what the agent left uncommitted with swarm's identity, so that work is not lost,
/// and then bundles HEAD without the base. git's own exits are 1 or above 100, so NOTHING_NEW is
/// the script's, and only an empty range or an unborn HEAD gives it; a git that fails, such as a
/// rev-list that cannot find the base, exits 1 with git's error.
const BUNDLE_SCRIPT: &str = r#"git=$3
"$git" add -A || exit 1
"$git" diff --cached --quiet --exit-code ||
  "$git" -c commit.gpgsign=false commit -q --no-verify -m "$2" || exit 1
if [ -n "$1" ]; then
  new=$("$git" rev-list -n 1 HEAD --not "$1") || exit 1
  [ -n "$new" ] || exit 3
  exec "$git" bundle create - HEAD --not "$1"
fi
"$git" rev-parse -q --verify HEAD >/dev/null
case $? in 0) ;; 1) exit 3 ;; *) exit 1 ;; esac
exec "$git" bundle create - HEAD
"#;
/// The end of the bundle step's errors that a failed run reports.
const ERROR_TAIL: u64 = 400;

#[derive(PartialEq)]
pub(crate) enum Bundled {
    Work,
    NothingNew,
}

/// The last lines that a step wrote to `errors`, on one line.
fn tail(mut errors: File) -> String {
    let start = errors
        .seek(SeekFrom::End(0))
        .unwrap_or(0)
        .saturating_sub(ERROR_TAIL);
    let mut text = Vec::new();
    let _ = errors.seek(SeekFrom::Start(start));
    let _ = errors.read_to_end(&mut text);

    let text = String::from_utf8_lossy(&text);
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    printable(&text, ERROR_TAIL as usize)
}

/// The bundle step: in the agent profile, with the agent's home and swarm's identity, so the
/// copy's own config and programs run only in the box, and with no secret of the agent's. Its
/// output goes to a file that flow-wrap makes, where the agent cannot write.
pub(crate) fn bundle(
    plan: &Publish,
    record: &mut RunFile,
    path: &Path,
    deadline: Instant,
    state: &Path,
    reported_stop_claim_error: &mut bool,
) -> Result<Bundled, String> {
    let fail = |cause: &str| format!("bundle step: {cause}");

    let out = runfile::new_file(&plan.bundle).map_err(|_| fail("bundle file could not be made"))?;
    let errors =
        runfile::new_file(&plan.bundle_errors).map_err(|_| fail("error file could not be made"))?;
    let errors_out = errors
        .try_clone()
        .map_err(|_| fail("error file could not be made"))?;

    let mut command = plan.bundler.clone();
    let message = format!("flow: work that run {} left uncommitted", record.run_id);
    command.extend(["/bin/sh", "-c", BUNDLE_SCRIPT, "sh"].map(OsString::from));
    command.push(plan.base.clone().unwrap_or_default().into());
    command.push(message.into());
    command.push(git::program().into());

    let mut env = plan.bundle_env.clone();
    for name in ["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"] {
        env.push((name.into(), NAME.into()));
    }
    for name in ["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"] {
        env.push((name.into(), EMAIL.into()));
    }

    let gated = Gated {
        command: &command,
        env: &env,
        cwd: &plan.copy,
        stdin: Stdio::null(),
        stdout: out.into(),
        stderr: errors_out.into(),
        fds: Vec::new(),
    };

    let child = start_step(
        gated,
        path,
        state,
        record,
        reported_stop_claim_error,
        |_| {},
    )
    .map_err(fail)?;

    let status = finish_step(child, path, record, deadline)
        .map_err(fail)?
        .ok_or_else(|| fail("hit the time limit"))?;

    match status.code() {
        Some(0) => Ok(Bundled::Work),
        Some(NOTHING_NEW) => Ok(Bundled::NothingNew),
        _ => Err(format!(
            "git could not bundle the agent's work ({}): {}",
            describe_exit(status),
            tail(errors)
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::tests::TestState;
    use std::process::Command;

    #[test]
    fn bundle_script_runs_a_git_whose_path_has_a_space() {
        use paperclip_flow::scratch_git;
        use std::os::unix::fs::PermissionsExt;
        let state = TestState::new();
        let repo = state.0.join("repo");
        scratch_git::git(&state.0, &["init", "-q", "repo"]).unwrap();
        scratch_git::commit_file(&repo, "a", b"a").unwrap();
        let base = scratch_git::git(&repo, &["rev-parse", "HEAD"]).unwrap();
        std::fs::write(repo.join("b"), "b").unwrap();

        // `xcrun --find git` prints a path in the developer folder, which may hold a space.
        let folder = state.0.join("Xcode 16.app");
        std::fs::create_dir(&folder).unwrap();
        let git = folder.join("git");
        std::fs::write(&git, "#!/bin/sh\nexec /usr/bin/git \"$@\"\n").unwrap();
        std::fs::set_permissions(&git, std::fs::Permissions::from_mode(0o700)).unwrap();

        let output = Command::new("/bin/sh")
            .args(["-c", BUNDLE_SCRIPT, "sh", base.trim(), "message"])
            .arg(&git)
            .current_dir(&repo)
            .envs(["GIT_AUTHOR_NAME", "GIT_COMMITTER_NAME"].map(|name| (name, NAME)))
            .envs(["GIT_AUTHOR_EMAIL", "GIT_COMMITTER_EMAIL"].map(|name| (name, EMAIL)))
            .output()
            .unwrap();
        let errors = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{errors}");
        assert!(output.stdout.starts_with(b"# v"), "{errors}");
    }
}
