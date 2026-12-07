//! The push's secrets: no start environment holds the GitHub token or a proxy password.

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
        .chain(&publish_env::NO_PROXIES)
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
