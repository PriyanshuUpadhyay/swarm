//! Pushes that wait for the owner: a CI change, no push access (m16), no remote, and the owner's
//! approve-push.

use super::*;
use publish::{publish_run, remote_refs};

/// flow-watchdog's approve-push of `run`, as the owner runs it.
fn approve_push(state: &State, run: &str) -> Command {
    let mut approve = watchdog(state);
    approve
        .env("HOME", state.owner())
        .env("PATH", state.path_env())
        .args([cli::APPROVE_PUSH, run]);
    approve
}

#[test]
fn ci_change_waits_for_the_owner() {
    let state = State::configured();
    // A file name may hold any byte but NUL and `/`; one that holds ESC and a line break must
    // not reach the owner's terminal or the Needs-you text as they are.
    let script = format!(
        "mkdir -p .GitHub/Workflows && echo on: push > .GitHub/Workflows/ci.yml &&
         echo on: push > \"$(printf '.github/workflows/x\\033[2K\\nfake line.yml')\" &&
         /usr/bin/git add . && {COMMIT_WORK}"
    );

    let (status, requests) = publish_run(&state, "ci", &script, &[]);
    assert!(!status.success());
    assert_settlement(requests, issue::BLOCKED);
    assert_eq!(remote_refs(&state), "", "a CI change was pushed");

    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries[0]["kind"], needs::CI_CHANGE);
    let cause = entries[0]["cause"].as_str().unwrap();
    assert!(cause.contains(".GitHub/Workflows/ci.yml"), "{cause}");
    assert!(cause.contains("x?[2K?fake line.yml"), "{cause}");
    assert!(!cause.chars().any(char::is_control), "{cause:?}");

    let mut approve = Running(approve_push(&state, "ci").spawn().unwrap());
    assert!(approve.wait().success());

    let pushed = git(&state.work(), &["rev-parse", "refs/flow/ci"]);
    assert_eq!(remote_refs(&state), format!("refs/heads/flow/ci {pushed}"));
    assert!(needs::list(state.path()).unwrap()[0]["handled_unix_secs"].is_u64());
}

#[test]
fn run_without_push_access_waits_and_goes_to_the_fork() {
    let state = State::configured();
    fs::write(state.root.path().join("gh-push"), "false\n").unwrap();

    let (status, requests) = publish_run(&state, "no-access", COMMIT_WORK, &[]);
    assert!(!status.success());
    assert_settlement(requests, issue::BLOCKED);
    assert_eq!(remote_refs(&state), "", "pushed without push access");
    let entries = needs::list(state.path()).unwrap();
    assert_eq!(entries[0]["kind"], needs::NEEDS_FORK);

    // The approval makes the owner's fork and pushes the run's branch there, not to origin: the
    // owner approved a push to the fork, so the run's one access check decides, also when a
    // second check would now say yes.
    fs::write(state.root.path().join("gh-push"), "true\n").unwrap();
    let mut approve = Running(approve_push(&state, "no-access").spawn().unwrap());
    assert!(approve.wait().success());

    assert_eq!(
        remote_refs(&state),
        "",
        "the approval of a fork push went to origin"
    );
    let pushed = git(&state.work(), &["rev-parse", "refs/flow/no-access"]);
    let fork = git(
        &state.fork(),
        &["for-each-ref", "--format=%(refname) %(objectname)"],
    );
    assert_eq!(fork, format!("refs/heads/flow/no-access {pushed}"));
    assert!(needs::list(state.path()).unwrap()[0]["handled_unix_secs"].is_u64());
}

#[test]
fn run_without_remote_keeps_its_work() {
    let state = State::configured();
    git(&state.work(), &["remote", "remove", "origin"]);

    let (status, requests) = publish_run(&state, "no-remote", COMMIT_WORK, &[]);

    assert!(!status.success());
    assert_settlement(requests, issue::BLOCKED);
    assert_eq!(
        needs::list(state.path()).unwrap()[0]["kind"],
        needs::NO_REMOTE
    );
    assert_eq!(
        git(
            &state.work(),
            &["log", "-1", "--format=%s", "refs/flow/no-remote"]
        ),
        "work"
    );
}
