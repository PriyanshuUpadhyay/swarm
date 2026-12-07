//! The push's GitHub token: only the push gets it, only for github.com over https.

use super::*;
use publish::{publish_run, read_group_start};

#[test]
fn push_token_stays_out_of_every_start_environment() {
    let state = State::configured();
    // A remote that never answers holds the push while it is read.
    let hold = state.hold_remote();

    let api = Api::new();
    let requests = api.serve(4);
    let tokens = [
        (publish_env::GH_TOKEN, "fixture-gh-secret"),
        (publish_env::GITHUB_TOKEN, "fixture-github-secret"),
    ];
    // Each other publish name, and an email of each identity prefix, whose `@` is no proxy
    // login; SSH_AUTH_SOCK must name a real socket, so it stays unset.
    let others: Vec<(String, String)> = publish_env::PUBLISH_ONLY
        .iter()
        .chain(&publish_env::PROXIES)
        .filter(|name| ![publish_env::SSH_AUTH_SOCK, tokens[0].0, tokens[1].0].contains(name))
        .map(|name| (name.to_string(), format!("fixture-{name}")))
        .chain(publish_env::PUBLISH_PREFIXES.map(|prefix| {
            let name = format!("{prefix}EMAIL");
            (name.clone(), format!("fixture-{name}@example.com"))
        }))
        .collect();

    let mut wrapper = Running(
        wrap(&state, &api, "held-push", "20")
            .envs(tokens)
            .envs(others.clone())
            .args(shell_out(&format!("env > env.txt; {COMMIT_WORK}")))
            .spawn()
            .unwrap(),
    );

    let connection = until(Instant::now() + PUSH_WAIT, || hold.accept().ok());
    let read = read_group_start(&state, "held-push");

    drop(connection);
    drop(hold);
    wrapper.wait();
    requests.join().unwrap();

    // The read reached the push, which got each other publish name, and no start environment or
    // argument held a token.
    assert!(
        read.contains("refs/flow/held-push:refs/heads/flow/held-push"),
        "{read}"
    );
    for (name, value) in &others {
        assert!(
            read.contains(&format!("{name}={value}")),
            "{name} missing: {read}"
        );
    }
    for (_, token) in tokens {
        assert!(!read.contains(token), "a token is readable: {read}");
    }

    // The agent got no publish name at all (owner decision m12).
    let agent_env = agent_pairs(&state, "held-push", "env.txt");
    for (name, _) in tokens.map(|(name, value)| (name.to_owned(), value)) {
        assert!(!agent_env.contains_key(&name), "{name} reached the agent");
    }
    for (name, _) in &others {
        assert!(!agent_env.contains_key(name), "{name} reached the agent");
    }
}

#[test]
fn access_check_uses_the_push_token() {
    // A GH_TOKEN that is not empty is the push's login, else gh's own login; the access check
    // asks with the same one.
    for (run, token, login) in [
        ("env-token", "fixture-env-token", "fixture-env-token"),
        ("gh-token", "", GH_LOGIN),
    ] {
        let state = State::configured();

        let (status, _) = publish_run(&state, run, COMMIT_WORK, &[("GH_TOKEN", token)]);

        assert!(status.success(), "{run}");
        let asked = fs::read_to_string(state.root.path().join("gh-api-login")).unwrap();
        assert_eq!(asked, login, "{run}");
    }
}

#[test]
fn push_to_an_ssh_remote_gets_no_token() {
    let state = State::configured();
    let hold = state.hold_remote();

    // An ssh remote on github.com, which the trusted clone's config sends to the held port.
    let name = state.repo_name();
    git(
        &state.work(),
        &[
            "remote",
            "set-url",
            "origin",
            &format!("git@github.com:{ORG}/{name}.git"),
        ],
    );

    let route = format!(
        "url.git://127.0.0.1:{}/.insteadOf",
        hold.local_addr().unwrap().port()
    );
    git(
        &state.work(),
        &["config", "--add", &route, "git@github.com:"],
    );

    let api = Api::new();
    let requests = api.serve(4);
    let mut wrapper = Running(
        wrap(&state, &api, "ssh-push", "20")
            .env(publish_env::GH_TOKEN, "fixture-gh-secret")
            .args(shell(COMMIT_WORK))
            .spawn()
            .unwrap(),
    );
    let connection = until(Instant::now() + PUSH_WAIT, || hold.accept().ok());

    // No process of the push holds the token pipe at its descriptor 4.
    let record = runfile::RunFile::read(&runfile::path(state.path(), "ssh-push").unwrap()).unwrap();
    for member in group::members(record.pgid).unwrap().known {
        let open = Command::new("/usr/sbin/lsof")
            .args(["-a", "-p", &member.pid.to_string(), "-d", "4", "-F", "t"])
            .output()
            .unwrap();
        let open = String::from_utf8_lossy(&open.stdout);
        assert!(
            !open.contains("tPIPE"),
            "the push holds a pipe at 4: {open}"
        );
    }

    drop(connection);
    drop(hold);
    wrapper.wait();
    requests.join().unwrap();
}

#[test]
fn proxy_login_refuses_the_push() {
    // The push's start environment is readable by other processes of the owner, so a proxy URL
    // with a password does not go there, and nothing is pushed. The refusal comes before the
    // access check, so a login that cannot push gets it too, not an approval to fork.
    let state = State::configured();
    fs::write(state.root.path().join("gh-push"), "false\n").unwrap();
    let proxy = (
        "HTTPS_PROXY",
        "http://user:fixture-proxy-secret@127.0.0.1:9",
    );

    let (status, requests) = publish_run(&state, "proxy-login", COMMIT_WORK, &[proxy]);

    assert!(!status.success());
    assert_settlement(requests, issue::BLOCKED);
    assert_eq!(publish::remote_refs(&state), "");
    let cause = settled_run(&state, "proxy-login")["settled"]["cause"].clone();
    assert!(cause.as_str().unwrap().contains("HTTPS_PROXY"), "{cause}");
}
