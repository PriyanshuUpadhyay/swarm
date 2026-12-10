//! Best-effort copy of recent `refs/flow/*` refs from the trusted clone into a run copy's
//! `refs/remotes/flow/*` so later runs can inspect or build on earlier Flow branches offline.

use super::{MAX_CHANGED, MAX_OUTPUT, RUN_REF_PREFIX, Use, fetch_args_prefix, git, succeeded};
use std::{
    ffi::OsStr,
    fs, io,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

/// Count cap on prior `refs/flow/*` refs copied into a run clone (per-bundle size is not
/// separately capped; wall-clock time is bounded by `COPY_TIMEOUT`).
const MAX_COPIED_FLOW_REFS: usize = 20;
/// Separate wall-clock budget for the best-effort prior flow ref copy so it cannot starve the run.
const COPY_TIMEOUT: Duration = Duration::from_secs(15);

/// Copy up to `MAX_COPIED_FLOW_REFS` most recently updated `refs/flow/*` into
/// `refs/remotes/flow/*` of `copy`, within `COPY_TIMEOUT` (capped by `deadline`). Logs a warning
/// and returns on failure so the run still starts.
pub(super) fn copy_recent(trusted: &Path, copy: &Path, deadline: Instant) {
    let copy_deadline = (Instant::now() + COPY_TIMEOUT).min(deadline);
    if let Err(error) = try_copy_recent(trusted, copy, copy_deadline) {
        eprintln!("flow-wrap: could not copy prior flow refs ({error})");
    }
}

fn try_copy_recent(trusted: &Path, copy: &Path, deadline: Instant) -> io::Result<()> {
    let names = recent_names(trusted, deadline)?;
    if names.is_empty() {
        return Ok(());
    }

    let refspecs: Vec<String> = names
        .into_iter()
        .map(|name| format!("+{RUN_REF_PREFIX}{name}:refs/remotes/flow/{name}"))
        .collect();

    if let Err(batch_err) = fetch_refspecs(trusted, copy, &refspecs, deadline) {
        if refspecs.len() == 1 {
            return Err(batch_err);
        }

        // A concurrent `delete_run_ref` aborts a multi-refspec fetch; retry surviving refs one by
        // one so one deleted ref does not drop the rest.
        let mut copied = false;
        for spec in &refspecs {
            if fetch_refspecs(trusted, copy, std::slice::from_ref(spec), deadline).is_ok() {
                copied = true;
            }
        }
        if !copied {
            return Err(batch_err);
        }
    }
    Ok(())
}

/// Up to `MAX_COPIED_FLOW_REFS` run IDs under `refs/flow/`, ordered by loose ref file mtime in
/// the trusted clone (`fixed_config` sets `gc.auto=0` and `maintenance.auto=false` so Flow refs
/// stay loose). Logs once if any ref has no readable loose file and falls back to name order.
fn recent_names(trusted: &Path, deadline: Instant) -> io::Result<Vec<String>> {
    let args = [
        "for-each-ref",
        "--format=%(refname:strip=2)",
        RUN_REF_PREFIX,
    ];

    let listed = succeeded(
        git(trusted, args, Use::Trusted, deadline, MAX_CHANGED),
        "git for-each-ref of flow refs",
    )?;

    let refs_dir = match refs_dir(trusted, deadline) {
        Ok(dir) => Some(dir),
        Err(error) => {
            eprintln!("flow-wrap: could not locate loose flow refs ({error}); ordering by name");
            None
        }
    };

    let listed = String::from_utf8_lossy(&listed);
    let mut missing_mtime = 0usize;
    let mut entries = Vec::new();

    for name in listed.lines() {
        if Instant::now() >= deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        let mtime = match refs_dir
            .as_deref()
            .and_then(|dir| fs::metadata(dir.join(name)).ok())
            .and_then(|meta| meta.modified().ok())
        {
            Some(mtime) => mtime,
            None => {
                missing_mtime += 1;
                SystemTime::UNIX_EPOCH
            }
        };
        entries.push((mtime, name.to_owned()));
    }

    if refs_dir.is_some() && missing_mtime > 0 {
        eprintln!(
            "flow-wrap: {missing_mtime} flow ref(s) have no loose file (packed); ordering those by name"
        );
    }

    entries.sort_by(|a, b| b.cmp(a));
    entries.truncate(MAX_COPIED_FLOW_REFS);
    Ok(entries.into_iter().map(|(_, name)| name).collect())
}

fn refs_dir(trusted: &Path, deadline: Instant) -> io::Result<PathBuf> {
    let flow_path = RUN_REF_PREFIX.trim_end_matches('/');
    let args = [
        "rev-parse",
        "--path-format=absolute",
        "--git-path",
        flow_path,
    ];

    let raw = succeeded(
        git(trusted, args, Use::Trusted, deadline, MAX_OUTPUT),
        "git rev-parse --git-path",
    )?;

    let text = String::from_utf8(raw).map_err(io::Error::other)?;
    Ok(PathBuf::from(text.trim()))
}

fn fetch_refspecs(
    trusted: &Path,
    copy: &Path,
    refspecs: &[String],
    deadline: Instant,
) -> io::Result<()> {
    let mut args = fetch_args_prefix();
    args.extend([
        OsStr::new("--no-tags"),
        OsStr::new("--"),
        trusted.as_os_str(),
    ]);
    args.extend(refspecs.iter().map(OsStr::new));

    let run = git(copy, args, Use::Trusted, deadline, MAX_OUTPUT);
    succeeded(run, "git fetch of flow refs").map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        commands::tests::TestState,
        git::{fixed_config, head, program},
    };
    use std::{fs::File, process::Command};

    #[test]
    fn recent_flow_refs_ignore_forged_committer_dates_and_cap_count() {
        let state = TestState::new();
        let repo = state.0.join("repo");
        let deadline = Instant::now() + Duration::from_secs(5);
        let head_of = || head(&repo, deadline).unwrap().unwrap();

        paperclip_flow::scratch_git::git(&state.0, &["init", "-q", "repo"]).unwrap();
        paperclip_flow::scratch_git::commit_file(&repo, "a", b"a").unwrap();
        let base_commit = head_of();

        // Make a commit with a far-future committer date and an older ref file mtime, using
        // hermetic git config so owner hooks or `commit.gpgsign` cannot affect the test.
        fs::write(repo.join("b"), b"b").unwrap();
        paperclip_flow::scratch_git::git(&repo, &["add", "b"]).unwrap();

        let status = Command::new(program())
            .current_dir(&repo)
            .args(["commit", "-q", "-m", "forged"])
            .env_clear()
            .envs(fixed_config(Use::Trusted))
            .env("GIT_AUTHOR_NAME", "a")
            .env("GIT_AUTHOR_EMAIL", "a@example")
            .env("GIT_COMMITTER_NAME", "a")
            .env("GIT_COMMITTER_EMAIL", "a@example")
            .env("GIT_COMMITTER_DATE", "2099-01-01T00:00:00Z")
            .status()
            .unwrap();
        assert!(status.success());

        // Name starts with `zzz-` so name-descending tiebreak alone would KEEP it; only mtime drops it.
        let forged = head_of();
        paperclip_flow::scratch_git::git(&repo, &["update-ref", "refs/flow/zzz-forged", &forged])
            .unwrap();

        let forged_file = File::options()
            .write(true)
            .open(repo.join(".git/refs/flow/zzz-forged"))
            .unwrap();
        forged_file
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(100))
            .unwrap();

        for i in 1..=MAX_COPIED_FLOW_REFS {
            let refname = format!("{RUN_REF_PREFIX}run-{i:02}");
            paperclip_flow::scratch_git::git(&repo, &["update-ref", &refname, &base_commit])
                .unwrap();
        }

        let picked = recent_names(&repo, deadline).unwrap();
        assert_eq!(picked.len(), MAX_COPIED_FLOW_REFS);
        assert!(
            !picked.iter().any(|name| name == "zzz-forged"),
            "{picked:?}"
        );
    }
}
