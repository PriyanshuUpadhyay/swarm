//! The owner's approval of a held push, which flow-watchdog's approve-push runs through
//! flow-wrap (owner decisions m15 and m16).

use super::*;

/// `gh repo fork`, which the owner's approval runs.
const FORK_TIMEOUT: Duration = paperclip_flow::push_answer::FORK_LIMIT;

/// The owner's approval of a push that flow-wrap held back: a CI change, a work folder that had
/// no remote, or a remote that the owner's GitHub login could not push to. The same fixed push,
/// outside a run, under the publish lock: to the remote when the run's one access check found
/// that the login may push to it (`access`), else to the owner's fork, which this makes with the
/// same login when the trusted clone has no fork remote yet (owner decision m16). A run held
/// before any access check, for a missing remote, is checked now. The token is read once, for the
/// check, the fork and the push. SIGTERM or SIGINT stops the push and its group.
pub(crate) fn approved(
    push: &Push,
    state: &Path,
    run_id: &str,
    access: Option<bool>,
    deadline: Instant,
) -> Result<(), String> {
    proxy_refusal(push)?;
    let url = git::remote_url(&push.work, REMOTE, deadline)
        .map_err(|error| format!("the remote could not be read: {error}"))?
        .ok_or(format!("work folder has no remote {REMOTE}"))?;
    let token = push.github_token(&url, deadline);

    let access = access.unwrap_or_else(|| has_push_access(push, &url, token.as_deref(), deadline));
    let remote = if access {
        Remote {
            name: REMOTE,
            url,
            token,
        }
    } else {
        let url = fork_url(push, token.as_deref(), deadline)?;
        Remote {
            name: FORK_REMOTE,
            url,
            token,
        }
    };

    if stop_signalled() {
        return Err(SIGNALLED.into());
    }

    let lock = lock::exclusive(&state.join("publish.lock"), deadline)
        .map_err(|_| "publish lock could not be acquired")?;
    let start = PushStart::new(push, run_id, &remote, &lock)?;
    let (child, mut gate) = spawn_gated(start.gated(push, Stdio::inherit(), Stdio::inherit()))?;
    drop(start);
    release(&mut gate).map_err(|_| "push gate failed")?;

    let status = loop {
        let step = deadline.min(Instant::now() + STEP);
        match group::wait(child.id() as i32, step) {
            Ok(None) if !stop_signalled() && Instant::now() < deadline => continue,
            waited => break waited.map_err(|_| "push wait failed"),
        }
    };
    end_step(child)?;

    match status? {
        Some(status) if status.success() => Ok(()),
        Some(status) => Err(format!(
            "push to {} failed ({})",
            remote.name,
            describe_exit(status)
        )),
        None if stop_signalled() => Err(SIGNALLED.into()),
        None => Err("push hit its time limit".into()),
    }
}

/// The URL of the owner's fork remote of the trusted clone. When it has none yet, gh makes the
/// fork and adds the remote with the push's login (owner decision m16).
fn fork_url(push: &Push, token: Option<&str>, deadline: Instant) -> Result<String, String> {
    let read = || {
        git::remote_url(&push.work, FORK_REMOTE, deadline)
            .map_err(|error| format!("the remote could not be read: {error}"))
    };
    if let Some(url) = read()? {
        return Ok(url);
    }

    let failed = |error: io::Error| format!("your fork could not be made: {error}");
    let login = token
        .map(|token| git::GhLogin::new(token, &push.tmp))
        .transpose()
        .map_err(failed)?;
    let env = match &login {
        Some(login) => login.env(push.gh_env()),
        None => push.gh_env(),
    };
    git::add_fork_remote(
        &push.work,
        &env,
        deadline.min(Instant::now() + FORK_TIMEOUT),
    )
    .map_err(failed)?;
    read()?.ok_or_else(|| "gh made no fork remote".to_owned())
}
