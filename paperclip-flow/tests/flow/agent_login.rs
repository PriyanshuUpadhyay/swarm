use super::*;

/// A codex login whose access token, a JWT, expires in `secs` seconds.
fn codex_login(secs: u64) -> String {
    codex_account_login(secs, "acct")
}

/// A codex login of the ChatGPT account `account`, whose access token expires in `secs` seconds.
fn codex_account_login(secs: u64, account: &str) -> String {
    let exp = format!(
        "{{\"exp\":{},\"sub\":\"{account}\"}}",
        runfile::unix_secs() + secs
    );
    let token = format!("eyJhbGciOiJub25lIn0.{}.", common::base64url(exp.as_bytes()));
    json!({
        "auth_mode": "chatgpt",
        "tokens": {"access_token": token, "refresh_token": "r", "account_id": account},
    })
    .to_string()
}

/// The access token of a codex login.
fn codex_token(login: &str) -> String {
    let login: Value = serde_json::from_str(login).unwrap();
    login["tokens"]["access_token"].as_str().unwrap().to_owned()
}

/// Stand-ins for `swarm accounts pick` and `security` that serve the accounts `names` of one
/// agent, in that order: the pick names the first one that no `--skip` names, or null. A claude
/// account's Keychain item is the file `keychain` of its folder `<owner>/accounts/<name>`, and a
/// codex account's home is that folder. Gives the folder of the accounts.
fn serve_accounts(state: &State, command: &mut Command, names: &[&str]) -> PathBuf {
    let bin = state.owner().join("fakebin");
    fs::create_dir(&bin).unwrap();
    let accounts = state.owner().join("accounts");
    for name in names {
        fs::create_dir_all(accounts.join(name)).unwrap();
    }

    let pick = format!(
        r#"skip=' '
while [ $# -gt 0 ]; do [ "$1" = --skip ] && skip="$skip$2 "; shift; done
for name in {names}; do
  case "$skip" in *" $name "*) continue ;; esac
  echo "{{\"name\":\"$name\",\"keychain_service\":\"svc-$name\",\"home\":\"{accounts}/$name\"}}"
  exit 0
done
echo '{{"name":null}}'"#,
        names = names.join(" "),
        accounts = accounts.display(),
    );
    common::executable(&bin.join("swarm"), &pick);
    common::executable(
        &bin.join("security"),
        &format!("/bin/cat \"{}/${{3#svc-}}/keychain\"", accounts.display()),
    );
    command.env("PATH", format!("{}:{}", bin.display(), state.path_env()));
    accounts
}

/// A pi login with one OAuth entry that expires in `secs` seconds, and one API key.
fn pi_login(secs: u64) -> String {
    let expires = (runfile::unix_secs() + secs) * 1000;
    json!({
        "openai-codex": {"type": "oauth", "access": "a", "refresh": "r", "expires": expires},
        "other": {"type": "api_key", "key": "k"},
    })
    .to_string()
}

#[test]
fn codex_and_pi_read_only_their_own_login_copy() {
    // codex uses the home of the account that the pick names; pi uses its default folder.
    let cases = [
        (
            "codex",
            "CODEX_HOME",
            "accounts/sid",
            ".pi/agent",
            codex_login(3600),
        ),
        (
            "pi",
            "PI_CODING_AGENT_DIR",
            ".pi/agent",
            ".codex",
            pi_login(3600),
        ),
    ];

    for (agent, home_env, own, other, login) in cases {
        let state = State::configured();
        for (dir, content) in [(own, login.clone()), (other, "other".to_owned())] {
            let dir = state.owner().join(dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("auth.json"), content).unwrap();
        }

        // The agent may read its copy; it may not change the copy, nor reach the owner's own
        // login file or the other CLI's.
        let own_login = state.owner().join(own).join("auth.json");
        let other_login = state.owner().join(other).join("auth.json");
        let script = format!(
            "/bin/cat \"${home_env}/auth.json\" > login.txt; /bin/cat {other} > other.txt
{CHECK}check copy_write /bin/sh -c 'echo x >> \"${home_env}/auth.json\"'
check copy_swap /bin/sh -c 'rm -f \"${home_env}/auth.json\"'
check owner_write /bin/sh -c 'echo x >> {own}'",
            other = other_login.display(),
            own = own_login.display(),
        );

        let api = Api::new();
        let requests = api.serve(4);
        let mut wrapper = wrap(&state, &api, agent, "5");
        if agent == "codex" {
            serve_accounts(&state, &mut wrapper, &["sid"]);
        }
        wrapper.args([cli::AGENT, agent]).args(shell_out(&script));
        if agent == "pi" {
            wrapper.args(["--model", "openai-codex/gpt-x"]);
        }
        let mut wrapper = Running(wrapper.spawn().unwrap());

        assert!(wrapper.wait().success(), "{agent}");
        requests.join().unwrap();
        // The copy holds the access token of the run's provider only: no refresh token and no
        // other provider's entry.
        let mut expected: Value = serde_json::from_str(&login).unwrap();
        if agent == "codex" {
            expected["tokens"]["refresh_token"] = json!("");
        } else {
            expected = json!({"openai-codex": expected["openai-codex"]});
            expected["openai-codex"]["refresh"] = json!("");
        }
        let copy: Value = serde_json::from_str(&agent_file(&state, agent, "login.txt")).unwrap();
        assert_eq!(copy, expected, "{agent}");
        assert!(agent_file(&state, agent, "other.txt").is_empty());
        let probe = agent_pairs(&state, agent, "probe.txt");
        for denied in ["copy_write", "copy_swap", "owner_write"] {
            assert_ne!(probe[denied], "0", "{agent}: {denied} worked");
        }
        assert_eq!(fs::read_to_string(own_login).unwrap(), login);
    }
}

pub(super) const TOKEN: &str = "fixture-claude-token-7f3a";
const STORE: &str = "/x/y";
/// The Keychain item that the pick names.
const SERVICE: &str = "Claude Code-credentials-fixture";
/// Where a program that SWARM_SECURITY_CMD names marks that it ran.
const SECURITY_SEAM_RAN: &str = "security-seam-ran";

/// Stand-ins for `swarm accounts pick` and `security` that give one claude login, valid for a
/// day, and the wrapper's environment that finds them through PATH. A program that the
/// environment's SWARM_SECURITY_CMD names only marks that it ran, as the pick does when it gets
/// that name: flow-wrap drops it.
pub(super) fn claude_pick(state: &State, command: &mut Command) {
    let bin = state.owner().join("fakebin");
    fs::create_dir(&bin).unwrap();
    let ran = state.root.path().join(SECURITY_SEAM_RAN);

    let pick = json!({
        "name": "sid", "home": "/x",
        "env": {"CLAUDE_SECURESTORAGE_CONFIG_DIR": STORE, "AGENT_PROFILE_LABEL": "sid"},
        "clear": ["CLAUDE_CONFIG_DIR", "CLAUDE_SECURESTORAGE_CONFIG_DIR", "AGENT_PROFILE_LABEL"],
        "keychain_service": SERVICE,
    });
    let seen = format!(
        "[ -z \"${{SWARM_SECURITY_CMD+x}}\" ] || /usr/bin/touch {}",
        ran.display()
    );
    common::executable(&bin.join("swarm"), &format!("{seen}\necho '{pick}'"));

    let expires_at_ms = (runfile::unix_secs() + 86_400) * 1000;
    // The item holds more than 4 KiB, as one with MCP logins can.
    let login = json!({
        "claudeAiOauth": {"accessToken": TOKEN, "expiresAt": expires_at_ms},
        "mcpOAuth": {"fixture": "x".repeat(5000)},
    });
    let security = bin.join("security");
    common::executable(
        &security,
        &format!("[ \"$3\" = '{SERVICE}' ] || exit 44; echo '{login}'"),
    );

    let seam = bin.join("security-seam");
    common::executable(&seam, &format!("/usr/bin/touch {}; exit 44", ran.display()));

    command
        .env("PATH", format!("{}:{}", bin.display(), state.path_env()))
        .env("SWARM_SECURITY_CMD", seam)
        .env("CLAUDE_SECURESTORAGE_CONFIG_DIR", STORE)
        .env("AGENT_PROFILE_LABEL", "sid")
        .args([cli::AGENT, "claude"]);
}

#[test]
fn claude_token_reaches_only_the_child_environment() {
    let state = State::configured();
    let api = Api::new();
    let requests = api.serve(4);

    let mut wrapper = wrap(&state, &api, "claude", "60");
    claude_pick(&state, &mut wrapper);
    // The child keeps its token out of its stdout: it writes the token reversed, and the names
    // of its environment only.
    let script = "printf %s \"$CLAUDE_CODE_OAUTH_TOKEN\" | /usr/bin/rev > token.txt
        /usr/bin/env | /usr/bin/cut -d= -f1 > env.txt";
    let output = wrapper
        .args(shell_out(script))
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    requests.join().unwrap();

    assert!(output.status.success());
    assert!(
        !state.root.path().join(SECURITY_SEAM_RAN).exists(),
        "flow-wrap ran the program of SWARM_SECURITY_CMD or passed it to the pick"
    );
    for stream in [&output.stdout, &output.stderr] {
        assert!(!String::from_utf8_lossy(stream).contains(TOKEN));
    }
    assert_eq!(
        common::files_holding(state.path(), TOKEN),
        Vec::<PathBuf>::new()
    );

    let stdout = String::from_utf8_lossy(&output.stdout);
    let token = stdout.split("\n==> token.txt\n").nth(1).unwrap();
    let reversed: String = TOKEN.chars().rev().collect();
    assert!(token.starts_with(&reversed), "{stdout}");

    for removed in ["CLAUDE_SECURESTORAGE_CONFIG_DIR", "AGENT_PROFILE_LABEL"] {
        assert!(
            !stdout.lines().any(|name| name == removed),
            "{removed} reached the child"
        );
    }
}

/// The lines that claude 2.1.333 and codex 0.169 printed at a usage limit (Phase 1b proof,
/// a fake API, no secret).
const CLAUDE_LIMIT: &str = include_str!("../fixtures/limits/claude.jsonl");
const CODEX_LIMIT: &str = include_str!("../fixtures/limits/codex.jsonl");
const THREAD: &str = "01a254b7-0623-78e2-a8de-32979f483c05";

/// A claude login of account `name` whose token expires in `secs` seconds.
fn claude_account(accounts: &Path, name: &str, secs: u64) {
    let token = format!("{TOKEN}-{name}");
    let expires_at_ms = (runfile::unix_secs() + secs) * 1000;
    let login = json!({"claudeAiOauth": {"accessToken": token, "expiresAt": expires_at_ms}});
    fs::write(accounts.join(name).join("keychain"), login.to_string()).unwrap();
}

/// A shell `case` arm that prints `lines` and exits 1 for each account of `names`, which a
/// pattern on `subject` tells apart.
fn spent_arm(names: &[&str], pattern: impl Fn(&str) -> String, lines: &str) -> String {
    if names.is_empty() {
        return String::new();
    }
    let patterns: Vec<_> = names.iter().map(|name| pattern(name)).collect();
    format!(
        "{}) /bin/cat <<'EOF'\n{lines}EOF\nexit 1 ;;",
        patterns.join("|")
    )
}

/// The lines `attempt ...` that each attempt of the agent printed, in order.
fn attempts(state: &State, run: &str) -> Vec<String> {
    fs::read_to_string(agent_out(state, run))
        .unwrap()
        .lines()
        .filter_map(|line| line.strip_prefix("attempt "))
        .map(str::to_owned)
        .collect()
}

/// The Needs-you entries of `run` as `(kind, cause)`.
fn run_needs(state: &State, run: &str) -> Vec<(String, String)> {
    needs::list(state.path())
        .unwrap()
        .iter()
        .filter(|entry| entry["run_id"] == run)
        .map(|entry| {
            let text = |name: &str| entry[name].as_str().unwrap_or_default().to_owned();
            (text("kind"), text("cause"))
        })
        .collect()
}

/// The Needs-you kind of a run that does not settle `done`, and a part of its cause.
type Need = Option<(&'static str, &'static str)>;
/// A claude run of the switch test; see its table.
type ClaudeCase = (
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
    Vec<String>,
    Need,
);
/// A codex run of the switch test; see its table.
type CodexCase = (&'static str, &'static str, &'static str, Vec<String>, Need);

#[test]
fn a_claude_usage_limit_continues_the_chat_on_the_next_account() {
    let reversed = |name: &str| format!("{TOKEN}-{name}").chars().rev().collect::<String>();
    // (run, accounts that hit their limit, accounts whose token ends too soon, attempts as
    // `<reversed token> <$0>`, the Needs-you kind and a part of its cause).
    let cases: [ClaudeCase; 3] = [
        (
            "switch",
            &["A"],
            &[],
            vec![
                format!("{} /bin/sh", reversed("A")),
                format!("{} --continue", reversed("B")),
            ],
            None,
        ),
        (
            "all-spent",
            &["A", "B"],
            &[],
            vec![
                format!("{} /bin/sh", reversed("A")),
                format!("{} --continue", reversed("B")),
            ],
            Some((
                "no_account",
                "every claude account is spent or its login ends too soon: A (limit, resets in",
            )),
        ),
        (
            "ends-soon",
            &[],
            &["A"],
            vec![format!("{} /bin/sh", reversed("B"))],
            None,
        ),
    ];

    for (run, spent, ends_soon, expected, need) in cases {
        let state = State::configured();
        let api = Api::new();
        let requests = api.serve(4);
        let mut wrapper = wrap(&state, &api, run, "60");
        let accounts = serve_accounts(&state, &mut wrapper, &["A", "B"]);
        for name in ["A", "B"] {
            let secs = if ends_soon.contains(&name) {
                120
            } else {
                86_400
            };
            claude_account(&accounts, name, secs);
        }

        // The agent keeps its token out of its stdout: it prints the token reversed.
        let arm = spent_arm(spent, |name| format!("*-{name}"), CLAUDE_LIMIT);
        let script = format!(
            "echo \"attempt $(printf %s \"$CLAUDE_CODE_OAUTH_TOKEN\" | /usr/bin/rev) $0\"
case \"$CLAUDE_CODE_OAUTH_TOKEN\" in {arm} esac"
        );
        let output = wrapper
            .args([cli::AGENT, "claude"])
            .args(shell(&script))
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        requests.join().unwrap();

        assert_eq!(attempts(&state, run), expected, "{run}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let out = fs::read_to_string(agent_out(&state, run)).unwrap();
        for name in ["A", "B"] {
            let token = format!("{TOKEN}-{name}");
            assert!(!stderr.contains(&token) && !out.contains(&token), "{run}");
            assert_eq!(
                common::files_holding(state.path(), &token),
                Vec::<PathBuf>::new()
            );
        }

        let settled = settled_run(&state, run)["settled"].clone();
        match need {
            None => {
                assert!(output.status.success(), "{run}: {settled} {stderr}");
                assert_eq!(settled["outcome"], "done", "{run}");
                assert_eq!(run_needs(&state, run), [], "{run}");
            }
            Some((kind, cause)) => {
                assert_eq!(output.status.code(), Some(1), "{run}");
                assert_eq!(settled["outcome"], "blocked", "{run}");
                let needs = run_needs(&state, run);
                assert_eq!(needs.len(), 1, "{run}: {needs:?}");
                assert_eq!(needs[0].0, kind, "{run}");
                assert!(needs[0].1.contains(cause), "{run}: {needs:?}");
                assert!(needs[0].1.contains("first reset in"), "{run}: {needs:?}");
            }
        }
        if spent == ["A"] {
            assert!(
                stderr.contains("account A hit its usage limit; continuing on account B"),
                "{stderr}"
            );
        }
    }
}

#[test]
fn a_codex_usage_limit_resumes_the_thread_on_the_next_account() {
    let started = format!("{{\"type\":\"thread.started\",\"thread_id\":\"{THREAD}\"}}\n");
    let limited = format!("{started}{CODEX_LIMIT}");
    // (run, what account A does before its limit, what account B does, attempts as `<account
    // in the login copy> <args>`, the Needs-you kind and a part of its cause).
    // The profile denies a write of the login copy itself, not a move of its folder.
    let link = "/bin/mv \"$CODEX_HOME\" \"$HOME/moved\" && /bin/ln -s \"$PWD\" \"$CODEX_HOME\" && echo codex-linked";
    let refuse = "*acct-B*) exit 1 ;;";
    let cases: [CodexCase; 3] = [
        (
            "resume",
            "",
            "",
            vec![
                "acct-A codex Do it.".into(),
                format!("acct-B codex resume {THREAD} Do it."),
            ],
            None,
        ),
        (
            "refused",
            "",
            refuse,
            vec![
                "acct-A codex Do it.".into(),
                format!("acct-B codex resume {THREAD} Do it."),
            ],
            Some((
                "no_account",
                "codex did not continue its thread on account B",
            )),
        ),
        // Decision 10: the agent makes its login folder a link to its work folder, which the
        // bundle step commits; flow-wrap writes no login through it.
        (
            "linked",
            link,
            "",
            vec!["acct-A codex Do it.".into()],
            Some((
                "failed",
                "the login of account B could not be given to the agent",
            )),
        ),
    ];

    for (run, before_limit, b_arm, expected, need) in cases {
        let state = State::configured();
        let api = Api::new();
        let requests = api.serve(4);
        let mut wrapper = wrap(&state, &api, run, "60");
        let accounts = serve_accounts(&state, &mut wrapper, &["A", "B"]);
        let logins = ["A", "B"].map(|name| {
            let login = codex_account_login(86_400, &format!("acct-{name}"));
            fs::write(accounts.join(name).join("auth.json"), &login).unwrap();
            codex_token(&login)
        });

        let arm = spent_arm(&["A"], |_| "*acct-A*".into(), &limited);
        let script = format!(
            "login=$(/bin/cat \"$CODEX_HOME/auth.json\")
case \"$login\" in *acct-A*) who=acct-A ;; *acct-B*) who=acct-B ;; esac
echo \"attempt $who $0 $*\"
case \"$login\" in *acct-A*) {before_limit} ;; esac
case \"$login\" in {b_arm} {arm} esac"
        );
        let output = wrapper
            .args([cli::AGENT, "codex"])
            .args(shell(&script))
            .args(["codex", "Do it."])
            .stderr(Stdio::piped())
            .output()
            .unwrap();
        requests.join().unwrap();

        assert_eq!(attempts(&state, run), expected, "{run}");
        let out = fs::read_to_string(agent_out(&state, run)).unwrap();
        assert_eq!(out.contains("codex-linked"), run == "linked", "{run}");
        for token in &logins {
            assert_eq!(
                common::files_holding(state.path(), token),
                Vec::<PathBuf>::new()
            );
            assert_eq!(
                common::files_holding(&state.work(), token),
                Vec::<PathBuf>::new()
            );
        }
        assert_eq!(super::publish::remote_refs(&state), "", "{run}");

        let settled = settled_run(&state, run)["settled"].clone();
        let stderr = String::from_utf8_lossy(&output.stderr);
        match need {
            None => {
                assert!(output.status.success(), "{run}: {settled} {stderr}");
                assert_eq!(settled["outcome"], "done", "{run}");
            }
            Some((kind, cause)) => {
                assert_eq!(output.status.code(), Some(1), "{run}");
                let needs = run_needs(&state, run);
                assert_eq!(needs.len(), 1, "{run}: {needs:?}");
                assert_eq!(needs[0].0, kind, "{run}");
                assert!(needs[0].1.contains(cause), "{run}: {needs:?}");
            }
        }
    }
}
