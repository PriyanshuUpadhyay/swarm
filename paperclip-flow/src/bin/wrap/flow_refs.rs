//! Best-effort copy of recent `refs/flow/*` refs from the trusted clone into a run copy's
//! `refs/remotes/flow/*` so later runs can inspect or build on earlier Flow branches offline.

use super::{FETCH_FLAGS, MAX_CHANGED, MAX_OUTPUT, RUN_REF_PREFIX, Use, git, succeeded};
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
/// the trusted clone (written only by flow-wrap outside the box, never forgeable by the agent).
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

    let refs_dir = refs_dir(trusted, deadline);
    let listed = String::from_utf8_lossy(&listed);
    let mut entries: Vec<(SystemTime, String)> = listed
        .lines()
        .map(|name| {
            let mtime = refs_dir
                .as_deref()
                .and_then(|dir| fs::metadata(dir.join(name)).ok())
                .and_then(|meta| meta.modified().ok())
                .unwrap_or(SystemTime::UNIX_EPOCH);
            (mtime, name.to_owned())
        })
        .collect();

    entries.sort_by(|a, b| b.cmp(a));
    entries.truncate(MAX_COPIED_FLOW_REFS);
    Ok(entries.into_iter().map(|(_, name)| name).collect())
}

fn refs_dir(trusted: &Path, deadline: Instant) -> Option<PathBuf> {
    let raw = succeeded(
        git(
            trusted,
            ["rev-parse", "--git-path", "refs/flow"],
            Use::Trusted,
            deadline,
            MAX_OUTPUT,
        ),
        "git rev-parse --git-path refs/flow",
    )
    .ok()?;

    let path = PathBuf::from(String::from_utf8(raw).ok()?.trim());
    Some(if path.is_absolute() {
        path
    } else {
        trusted.join(path)
    })
}

fn fetch_refspecs(
    trusted: &Path,
    copy: &Path,
    refspecs: &[String],
    deadline: Instant,
) -> io::Result<()> {
    let mut args: Vec<&OsStr> = vec![OsStr::new("fetch")];
    args.extend(FETCH_FLAGS.iter().map(OsStr::new));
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
        git::{head, program},
    };
    use std::{fs::File, process::Command};

    #[test]
    fn recent_flow_refs_ignore_forged_committer_dates_and_cap_count() {
        let state = TestState::new();
        let repo = state.0.join("repo");
        paperclip_flow::scratch_git::git(&state.0, &["init", "-q", "repo"]).unwrap();
        paperclip_flow::scratch_git::commit_file(&repo, "a", b"a").unwrap();

        let base_commit = head(&repo, Instant::now() + Duration::from_secs(5))
            .unwrap()
            .unwrap();
        // Make a commit with a far-future committer date and an older ref file mtime.
        fs::write(repo.join("b"), b"b").unwrap();
        paperclip_flow::scratch_git::git(&repo, &["add", "b"]).unwrap();

        let status = Command::new(program())
            .current_dir(&repo)
            .args(["commit", "-q", "-m", "forged"])
            .env("GIT_AUTHOR_NAME", "a")
            .env("GIT_AUTHOR_EMAIL", "a@example")
            .env("GIT_COMMITTER_NAME", "a")
            .env("GIT_COMMITTER_EMAIL", "a@example")
            .env("GIT_COMMITTER_DATE", "2099-01-01T00:00:00Z")
            .status()
            .unwrap();
        assert!(status.success());

        let forged = head(&repo, Instant::now() + Duration::from_secs(5))
            .unwrap()
            .unwrap();
        paperclip_flow::scratch_git::git(&repo, &["update-ref", "refs/flow/forged", &forged])
            .unwrap();
        let forged_file = File::options()
            .write(true)
            .open(repo.join(".git/refs/flow/forged"))
            .unwrap();
        forged_file
            .set_modified(SystemTime::UNIX_EPOCH + Duration::from_secs(100))
            .unwrap();

        for i in 1..=MAX_COPIED_FLOW_REFS {
            let refname = format!("{RUN_REF_PREFIX}run-{i:02}");
            paperclip_flow::scratch_git::git(&repo, &["update-ref", &refname, &base_commit])
                .unwrap();
        }

        let picked = recent_names(&repo, Instant::now() + Duration::from_secs(5)).unwrap();
        assert_eq!(picked.len(), MAX_COPIED_FLOW_REFS);
        assert!(!picked.iter().any(|name| name == "forged"), "{picked:?}");
    }
}
