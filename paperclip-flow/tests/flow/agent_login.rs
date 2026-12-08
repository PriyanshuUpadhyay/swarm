use super::*;

/// A token life that outlasts every test run.
pub(super) const A_DAY: u64 = 86_400;

/// A codex login of the ChatGPT account `account`, whose access token expires in `secs` seconds.
pub(super) fn codex_login(secs: u64, account: &str) -> String {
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
pub(super) fn codex_token(login: &str) -> String {
    let login: Value = serde_json::from_str(login).unwrap();
    login["tokens"]["access_token"].as_str().unwrap().to_owned()
}

/// How the stand-in `swarm accounts pick` treats `--skip`.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Skip {
    /// It names the first account that no `--skip` names, or null.
    Honored,
    /// It names the accounts in turn, as a `swarm` would that ignored `--skip`.
    Ignored,
    /// As Honored, but a pick with a `--skip` first stops Flow, as the owner would while it runs.
    StopsFlow,
}

/// Stand-ins for `swarm accounts pick` and `security` that serve the accounts `names` of one
/// agent, in that order. A claude account's Keychain item is the file `keychain` of its folder
/// `<owner>/accounts/<name>`, and a codex account's home is that folder. Gives the folder of the
/// accounts.
pub(super) fn serve_accounts(
    state: &State,
    command: &mut Command,
    names: &[&str],
    skip: Skip,
) -> PathBuf {
    let bin = state.owner().join("fakebin");
    fs::create_dir(&bin).unwrap();
    let accounts = state.owner().join("accounts");
    for name in names {
        fs::create_dir_all(accounts.join(name)).unwrap();
    }

    let answer = format!(
        r#"answer() {{ echo "{{\"name\":\"$1\",\"keychain_service\":\"svc-$1\",\"home\":\"{}/$1\"}}"; exit 0; }}"#,
        accounts.display()
    );

    let stop = match skip {
        Skip::StopsFlow => format!(
            "case \"$*\" in *--skip=*) /usr/bin/touch '{}' ;; esac\n",
            state.path().join("stopped.json").display()
        ),
        _ => String::new(),
    };
    let choose = match skip {
        Skip::Honored | Skip::StopsFlow => format!(
            r#"skip=' '
for arg in "$@"; do case "$arg" in --skip=*) skip="$skip${{arg#--skip=}} " ;; esac; done
for name in {names}; do
  case "$skip" in *" $name "*) ;; *) answer "$name" ;; esac
done
echo '{{"name":null}}'"#,
            names = names.join(" "),
        ),
        Skip::Ignored => format!(
            r#"count={count}
n=$(/bin/cat "$count" 2>/dev/null || echo 0)
echo $((n + 1)) > "$count"
set -- {names}
shift $((n % $#))
answer "$1""#,
            count = bin.join("picks").display(),
            names = names.join(" "),
        ),
    };
    common::executable(&bin.join("swarm"), &format!("{answer}\n{stop}{choose}"));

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
            codex_login(3600, "acct"),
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
            serve_accounts(&state, &mut wrapper, &["sid"], Skip::Honored);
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

    let expires_at_ms = (runfile::unix_secs() + A_DAY) * 1000;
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
