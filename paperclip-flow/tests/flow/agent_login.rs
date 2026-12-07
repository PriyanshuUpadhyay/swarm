use super::*;

/// A codex login whose access token, a JWT, expires in `secs` seconds.
fn codex_login(secs: u64) -> String {
    let exp = format!("{{\"exp\":{}}}", runfile::unix_secs() + secs);
    let token = format!("eyJhbGciOiJub25lIn0.{}.", base64url(exp.as_bytes()));
    json!({"auth_mode": "chatgpt", "tokens": {"access_token": token, "refresh_token": "r"}})
        .to_string()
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

fn base64url(bytes: &[u8]) -> String {
    const LETTERS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut text = String::new();
    for chunk in bytes.chunks(3) {
        let mut value = 0_u32;
        for (index, byte) in chunk.iter().enumerate() {
            value |= u32::from(*byte) << (16 - 8 * index);
        }
        for index in 0..=chunk.len() {
            text.push(LETTERS[(value >> (18 - 6 * index) & 63) as usize] as char);
        }
    }
    text
}

#[test]
fn codex_and_pi_read_only_their_own_login_copy() {
    // codex follows the wrapper's CODEX_HOME; pi uses its default folder.
    let cases = [
        (
            "codex",
            "CODEX_HOME",
            "codex-home",
            ".pi/agent",
            true,
            codex_login(3600),
        ),
        (
            "pi",
            "PI_CODING_AGENT_DIR",
            ".pi/agent",
            ".codex",
            false,
            pi_login(3600),
        ),
    ];

    for (agent, home_env, own, other, set_home, login) in cases {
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
        if set_home {
            wrapper.env(home_env, state.owner().join(own));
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

fn files_holding(dir: &Path, secret: &str) -> Vec<std::path::PathBuf> {
    let mut found = Vec::new();
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_symlink() {
            continue;
        }
        if path.is_dir() {
            found.extend(files_holding(&path, secret));
        } else if String::from_utf8_lossy(&fs::read(&path).unwrap()).contains(secret) {
            found.push(path);
        }
    }
    found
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
    assert_eq!(files_holding(state.path(), TOKEN), Vec::<PathBuf>::new());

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
