//! `--profile <name>`: resolve a Swarm role runner into a boxed CLI command.

use super::{
    agent_login::{A_DAY, TOKEN, codex_login},
    *,
};

fn pi_login(secs: u64) -> String {
    let expires = (runfile::unix_secs() + secs) * 1000;
    json!({
        "openai-codex": {"type": "oauth", "access": "pi-access", "refresh": "r", "expires": expires},
    })
    .to_string()
}

fn setup_profile_fakes(state: &State, wrapper: &mut Command) {
    let fakebin = state.owner().join("fakebin");
    let local_bin = state.owner().join(".local/bin");
    let accounts = state.owner().join("accounts");
    fs::create_dir_all(&fakebin).unwrap();
    fs::create_dir_all(&local_bin).unwrap();
    fs::create_dir_all(accounts.join("sid")).unwrap();

    // Claude login (via stand-in security), Codex login, and Pi login.
    let expires_at_ms = (runfile::unix_secs() + A_DAY) * 1000;
    let claude_json =
        json!({"claudeAiOauth": {"accessToken": TOKEN, "expiresAt": expires_at_ms}}).to_string();
    fs::write(accounts.join("sid/keychain"), claude_json).unwrap();
    fs::write(accounts.join("sid/auth.json"), codex_login(A_DAY, "acct")).unwrap();
    let pi_dir = state.owner().join(".pi/agent");
    fs::create_dir_all(&pi_dir).unwrap();
    fs::write(pi_dir.join("auth.json"), pi_login(A_DAY)).unwrap();

    // Stand-in CLIs inside OWNER/.local/bin so sandbox-exec allows executing them.
    for cli in ["claude", "codex", "pi"] {
        let script = format!(
            r#"printf 'cli={cli}\n'
printf 'claude_token=%s\n' "${{CLAUDE_CODE_OAUTH_TOKEN:+set}}"
printf 'codex_login=%s\n' "$([ -f "${{CODEX_HOME:-/nonexistent}}/auth.json" ] && echo yes)"
printf 'pi_login=%s\n' "$([ -f "${{PI_CODING_AGENT_DIR:-/nonexistent}}/auth.json" ] && echo yes)"
for arg in "$@"; do printf 'arg=%s\n' "$arg"; done"#
        );
        common::executable(&local_bin.join(cli), &script);
    }

    let roles_json = json!({
        "profiles": [
            {
                "name": "chat",
                "runners": [
                    {"provider": "agy", "model": "gemini-4-neon-high", "effort": "high"},
                    {"provider": "pi", "model": "claude-bridge/claude-opus-5-5", "effort": "high"}
                ]
            },
            {
                "name": "agy-only",
                "runners": [
                    {"provider": "agy", "model": "gemini-4-neon-high", "effort": "high"}
                ]
            }
        ]
    });

    let swarm_script = format!(
        r#"case "$1 $2" in
  "accounts pick")
    echo '{{"name":"sid","keychain_service":"svc-sid","home":"{acct}/sid"}}'
    exit 0 ;;
  "roles --json")
    printf '%s\n' '{roles}'
    exit 0 ;;
  "roles get")
    shift 2
    [ "$1" = "--" ] && shift
    case "$1" in
      build)
        echo '{{"provider":"pi","model":"claude-bridge/claude-opus-5-5","effort":"medium","role":"build"}}'
        exit 0 ;;
      code.complex)
        echo '{{"provider":"pi","model":"openai-codex/gpt-6.2-sol","effort":"high","role":"code.complex"}}'
        exit 0 ;;
      search.web)
        echo '{{"provider":"codex","model":"gpt-6.1-sol","effort":"high","role":"search.web"}}'
        exit 0 ;;
      chat)
        echo '{{"provider":"agy","model":"gemini-4-neon-high","effort":"high","role":"chat"}}'
        exit 0 ;;
      agy-only)
        echo '{{"provider":"agy","model":"gemini-4-neon-high","effort":"high","role":"agy-only"}}'
        exit 0 ;;
      *)
        echo "swarm: profile '$1' is not defined" >&2
        exit 1 ;;
    esac ;;
esac
exit 1"#,
        acct = accounts.display(),
        roles = roles_json,
    );
    common::executable(&fakebin.join("swarm"), &swarm_script);
    common::executable(
        &fakebin.join("security"),
        &format!("/bin/cat \"{}/sid/keychain\"", accounts.display()),
    );

    wrapper.env(
        "PATH",
        format!(
            "{}:{}:{}",
            fakebin.display(),
            local_bin.display(),
            state.path_env()
        ),
    );
}

#[test]
fn profile_resolves_claude_bridge_pi_codex_and_skips_agy() {
    let cases = [
        (
            "build",
            "run-build",
            "plan task",
            "claude",
            "claude_token=set",
            vec![
                "-p",
                "plan task",
                "--output-format",
                "stream-json",
                "--verbose",
                "--dangerously-skip-permissions",
                "--model",
                "claude-opus-5-5",
                "--effort",
                "medium",
            ],
        ),
        (
            "code.complex",
            "run-pi",
            "write patch",
            "pi",
            "pi_login=yes",
            vec![
                "--model",
                "openai-codex/gpt-6.2-sol",
                "--thinking",
                "high",
                "--no-session",
                "-p",
                "write patch",
            ],
        ),
        (
            "search.web",
            "run-codex",
            "find docs",
            "codex",
            "codex_login=yes",
            vec![
                "exec",
                "--json",
                "--dangerously-bypass-approvals-and-sandbox",
                "-m",
                "gpt-6.1-sol",
                "-c",
                "model_reasoning_effort=\"high\"",
                "find docs",
            ],
        ),
        (
            "chat",
            "run-chat",
            "answer user",
            "claude",
            "claude_token=set",
            vec![
                "-p",
                "answer user",
                "--output-format",
                "stream-json",
                "--verbose",
                "--dangerously-skip-permissions",
                "--model",
                "claude-opus-5-5",
                "--effort",
                "high",
            ],
        ),
    ];

    for (profile, run_id, prompt, expected_cli, expected_login, expected_args) in cases {
        let state = State::configured();
        let api = Api::new();
        let requests = api.serve(4);
        let mut wrapper = wrap(&state, &api, run_id, "30");
        setup_profile_fakes(&state, &mut wrapper);
        wrapper.args([cli::PROFILE, profile, cli::COMMAND_START, prompt]);

        let output = wrapper.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(output.status.success(), "{profile}: {stderr}");
        requests.join().unwrap();

        let text = fs::read_to_string(agent_out(&state, run_id)).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert!(
            lines.contains(&format!("cli={expected_cli}").as_str()),
            "{profile}: {text}"
        );
        assert!(
            lines.contains(&expected_login),
            "{profile}: missing {expected_login} in {text}"
        );
        let got_args: Vec<_> = lines
            .iter()
            .filter_map(|line| line.strip_prefix("arg="))
            .collect();
        assert_eq!(got_args, expected_args, "{profile}");
    }
}

#[test]
fn profile_rejects_bad_cli_and_unresolvable_profiles() {
    let state = State::configured();
    let api = Api::new();

    // Mutually exclusive with --agent, and prompt must be a single argument.
    for bad in [
        vec![cli::PROFILE, "build", cli::AGENT, "claude", "--", "hi"],
        vec![cli::PROFILE, "build", "--", "one", "two"],
    ] {
        let mut wrapper = wrap(&state, &api, "run-bad-cli", "30");
        wrapper.args(bad);
        let output = wrapper.output().unwrap();
        assert_eq!(output.status.code(), Some(2));
    }

    // Missing profile and agy-only profile settle blocked with no_account.
    for (profile, run_id) in [("missing", "run-missing"), ("agy-only", "run-agy-only")] {
        let state = State::configured();
        let api = Api::new();
        let requests = api.serve(4);
        let mut wrapper = wrap(&state, &api, run_id, "30");
        setup_profile_fakes(&state, &mut wrapper);
        wrapper.args([cli::PROFILE, profile, cli::COMMAND_START, "hello"]);

        let output = wrapper.output().unwrap();
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(1), "{profile}: {stderr}");
        requests.join().unwrap();

        let settled = settled_run(&state, run_id)["settled"].clone();
        assert_eq!(settled["outcome"], "not_started", "{profile}");
        let entries: Vec<_> = needs::list(state.path())
            .unwrap()
            .into_iter()
            .filter(|entry| entry["run_id"] == run_id)
            .collect();
        assert_eq!(entries.len(), 1, "{profile}: {entries:?}");
        assert_eq!(entries[0]["kind"], "no_account", "{profile}");
    }
}
