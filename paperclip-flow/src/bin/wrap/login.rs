//! The agent's login, read outside the box before any lock: claude's token from the account
//! that `swarm accounts pick` names, or the content of the codex or pi login file, which the agent
//! gets as its own copy.

use super::{
    boundary::{LOGIN_READ_TIMEOUT, Start},
    commands::Refusal,
    start_env::{CODEX_HOME, PI_CODING_AGENT_DIR, setting},
};
use paperclip_flow::{
    base64::base64_text,
    group, keychain,
    needs::NO_ACCOUNT,
    pi::{PiProvider, pi_provider},
    runfile::unix_secs,
};
use serde_json::{Map, Value, json};
use std::{
    borrow::Cow,
    ffi::OsString,
    fs::File,
    io::{ErrorKind, Read},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};

/// `swarm accounts pick` loads the accounts in 2 s and may then refresh their usage in 8 s.
const PICK_TIMEOUT: Duration = Duration::from_secs(15);
const MAX_PICK: u64 = 64 * 1024;
/// A claude Keychain item can hold more than the login, such as MCP logins.
const MAX_CLAUDE_LOGIN: u64 = 64 * 1024;
/// A codex or pi login file holds a few tokens.
const MAX_LOGIN_FILE: u64 = 64 * 1024;
/// pi's settings file, which names its default provider.
const MAX_SETTINGS_FILE: u64 = 1024 * 1024;
/// pi 1.6's flags that take the next argument as their value (cli/args.js parseArgs).
const PI_VALUE_FLAGS: [&str; 23] = [
    "--provider",
    "--model",
    "--models",
    "--api-key",
    "--system-prompt",
    "--append-system-prompt",
    "--name",
    "-n",
    "--session",
    "--session-id",
    "--fork",
    "--session-dir",
    "--tools",
    "-t",
    "--exclude-tools",
    "-xt",
    "--thinking",
    "--export",
    "--extension",
    "-e",
    "--skill",
    "--prompt-template",
    "--theme",
];
/// pi 1.6's long flags that take no value; another long flag takes the next argument when it is
/// no flag and no `@file`.
const PI_PLAIN_FLAGS: [&str; 17] = [
    "--help",
    "--version",
    "--continue",
    "--resume",
    "--no-session",
    "--no-tools",
    "--no-builtin-tools",
    "--no-extensions",
    "--no-mcp",
    "--no-skills",
    "--no-prompt-templates",
    "--no-themes",
    "--no-context-files",
    "--verbose",
    "--approve",
    "--no-approve",
    "--offline",
];
/// A login token must outlive the run's time limit by this much. claude does not refresh a
/// token that it gets in its environment; codex and pi refresh one that expires within 5
/// minutes, so their copy holds no refresh token, and the token must last the run.
const TOKEN_MARGIN_SECS: u64 = 300;
pub(super) const TOKEN_ENV: &str = "CLAUDE_CODE_OAUTH_TOKEN";
/// The program that reads a Keychain item, found through PATH as swarm finds it. flow-wrap's PATH
/// is Paperclip's, and no folder on it is one that the agent profile may write; the flow tests
/// put a stand-in there.
const SECURITY: &str = "security";

/// The agent's login: claude's token goes only into the child's environment; codex and pi get
/// a copy of their login file in the run home, which the profile lets them read only. The copy
/// holds only the access token of the run's one provider, and no refresh token.
pub(super) enum Login {
    None,
    Claude(String),
    File {
        dir_env: &'static str,
        dir: &'static str,
        content: Vec<u8>,
    },
}

/// The agents whose login is a file, with its folder setting, its default folder below the
/// owner home, and the rule that finds its token's expiry.
#[derive(Clone, Copy)]
pub(super) enum LoginFile {
    Codex,
    Pi,
}

/// Pick the claude account and read its subscription token, outside the sandbox.
pub(super) fn claude_login(limit_secs: u64) -> Result<Login, Refusal> {
    let refuse = |cause| (NO_ACCOUNT, cause);
    let mut pick = Command::new("swarm");
    pick.args(["accounts", "pick", "--provider", "claude", "--json"]);
    let pick = match group::output_until(&mut pick, Instant::now() + PICK_TIMEOUT, MAX_PICK) {
        Ok((status, output)) if status.success() => serde_json::from_slice::<Value>(&output).ok(),
        _ => None,
    }
    .ok_or(refuse("claude account pick failed"))?;

    // `auto` with no usable account picks name null, which means claude's own default login
    // (ADR 0081); an unattended run settles no_account instead.
    if !pick["name"].is_string() {
        return Err(refuse("no claude account is usable"));
    }

    // swarm owns the rule that names a claude account's Keychain item.
    let service = pick["keychain_service"]
        .as_str()
        .ok_or(refuse("claude account pick has no keychain_service"))?;
    let deadline = Instant::now() + LOGIN_READ_TIMEOUT;
    let login = keychain::read_with(SECURITY.as_ref(), service, deadline, MAX_CLAUDE_LOGIN)
        .ok()
        .flatten()
        .and_then(|login| serde_json::from_str::<Value>(&login).ok())
        .ok_or(refuse("claude account login could not be read"))?;

    let oauth = &login["claudeAiOauth"];
    let token = oauth["accessToken"]
        .as_str()
        .filter(|token| !token.is_empty())
        .ok_or(refuse("claude account login has no token"))?;
    let expires_millis = oauth["expiresAt"]
        .as_u64()
        .ok_or(refuse("claude token has no expiry"))?;
    if !outlives(expires_millis / 1000, limit_secs) {
        return Err(refuse("claude token expires before the run's time limit"));
    }
    Ok(Login::Claude(token.to_owned()))
}

fn outlives(expires_secs: u64, limit_secs: u64) -> bool {
    expires_secs >= unix_secs().saturating_add(limit_secs.saturating_add(TOKEN_MARGIN_SECS))
}

impl LoginFile {
    fn names(self) -> (&'static str, &'static str) {
        match self {
            Self::Codex => (CODEX_HOME, ".codex"),
            Self::Pi => (PI_CODING_AGENT_DIR, ".pi/agent"),
        }
    }

    /// The agent's copy of the login in `folder` and the expiry of the token in it that the CLI
    /// would refresh, in Unix seconds, or the cause of a refusal. The copy keeps only what the
    /// CLI needs to use the current access token of the run's provider: the refresh token is
    /// empty, which both CLIs accept (codex 0.169 `login status` and pi 1.6 read such a copy),
    /// and no other provider's entry or key is in it. An API key login has no token to refresh.
    fn agent_copy(self, login: &Value, folder: &Path, start: &Start) -> Copied {
        match self {
            Self::Codex => codex_copy(login),
            Self::Pi => pi_copy(login, &pi_run_provider(start.command, folder, start.work)?),
        }
    }
}

/// An agent's login copy and its token's expiry, or the cause of a refusal.
type Copied = Result<(Value, Option<u64>), &'static str>;

/// codex refreshes when the JWT `exp` of `tokens.access_token` is less than 5 minutes away, and
/// reads `last_refresh` only for a token without a readable `exp` (codex-rs
/// login/src/auth/manager.rs should_refresh_proactively).
fn codex_copy(login: &Value) -> Copied {
    let tokens = &login["tokens"];
    if tokens.is_null() {
        let key = login["OPENAI_API_KEY"]
            .as_str()
            .ok_or("codex login has no token and no API key")?;
        return Ok((json!({"OPENAI_API_KEY": key}), None));
    }

    let expiry = tokens["access_token"]
        .as_str()
        .and_then(jwt_expiry)
        .ok_or("codex login has no readable token expiry")?;
    let mut kept = only(tokens, &["id_token", "access_token", "account_id"]);
    kept.insert("refresh_token".into(), json!(""));

    let mut copy = only(login, &["auth_mode", "last_refresh"]);
    copy.insert("tokens".into(), Value::Object(kept));
    if login.get("OPENAI_API_KEY").is_some() {
        copy.insert("OPENAI_API_KEY".into(), Value::Null);
    }
    Ok((Value::Object(copy), Some(expiry)))
}

/// pi's entry of the run's provider: an `oauth` entry has `expires` in Unix milliseconds, and pi
/// refreshes its token 5 minutes before then (pi-ai auth/resolve.js resolveStoredOAuth); an
/// `api_key` entry has no expiry. The agent gets no other login, so a provider with no entry
/// refuses the start.
fn pi_copy(login: &Value, provider: &str) -> Copied {
    let entries = login.as_object().ok_or("pi login is not a JSON object")?;
    let (name, entry) = entries
        .get_key_value(provider)
        .ok_or("pi login has no entry for the run's provider")?;

    let mut entry = entry.clone();
    let expiry = match entry["type"].as_str() {
        Some("api_key") => None,
        Some("oauth") => {
            let expires = entry["expires"]
                .as_u64()
                .ok_or("pi login has no readable token expiry")?;
            entry["refresh"] = json!("");
            Some(expires / 1000)
        }
        _ => return Err("pi login has an entry of an unknown type"),
    };
    let copy = Map::from_iter([(name.clone(), entry)]);
    Ok((Value::Object(copy), expiry))
}

/// The fields of `value` that `names` lists and it has.
fn only(value: &Value, names: &[&str]) -> Map<String, Value> {
    names
        .iter()
        .filter_map(|&name| Some((name.to_owned(), value.get(name)?.clone())))
        .collect()
}

/// The provider that a pi command runs on, as pi 1.6 chooses it (paperclip_flow::pi), from the
/// owner's settings in `dir`. A run whose provider pi would search for gets no login: the agent
/// could need another provider's. pi merges the work folder's `.pi/settings.json` over the
/// owner's when it trusts the project, so a run with no `--model` refuses when that file exists.
fn pi_run_provider(command: &[OsString], dir: &Path, work: &Path) -> Result<String, &'static str> {
    let [provider, model, models] = pi_args(command);
    let settings = || {
        if work.join(".pi/settings.json").symlink_metadata().is_ok() {
            return Err(
                "the work folder's .pi/settings.json may choose pi's provider; name it with --model provider/id",
            );
        }
        let content = match read_at_most(&dir.join("settings.json"), MAX_SETTINGS_FILE) {
            Ok(content) => content,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(json!({})),
            Err(error) if error.kind() == ErrorKind::FileTooLarge => {
                return Err("pi settings.json is too large");
            }
            Err(_) => return Err("pi settings.json could not be read"),
        };
        serde_json::from_slice::<Value>(&content)
            .ok()
            .filter(Value::is_object)
            .ok_or("pi settings.json is not a JSON object")
    };

    match pi_provider(
        provider.as_deref(),
        model.as_deref(),
        models.as_deref(),
        settings,
    )? {
        PiProvider::Named(provider) => Ok(provider),
        PiProvider::Searched => Err("pi's provider is not named; name it with --model provider/id"),
    }
}

/// The last `--provider`, `--model` and `--models` values of a pi command, as pi 1.6's
/// cli/args.js parseArgs reads its arguments: a flag's value is never read as a flag, and `--`
/// ends the flags.
fn pi_args(command: &[OsString]) -> [Option<Cow<'_, str>>; 3] {
    let args: Vec<_> = command
        .iter()
        .skip(1)
        .map(|arg| arg.to_string_lossy())
        .collect();
    let next_is =
        |at: usize, rule: fn(&str) -> bool| args.get(at + 1).is_some_and(|next| rule(next));
    let mut found = [None, None, None];
    let mut at = 0;
    while let Some(arg) = args.get(at) {
        let arg = arg.as_ref();
        let takes_value = match arg {
            "--" => break,
            _ if PI_VALUE_FLAGS.contains(&arg) => at + 1 < args.len(),
            "--print" | "-p" => next_is(at, |next| {
                !next.starts_with('@') && (!next.starts_with('-') || next.starts_with("---"))
            }),
            "--mode" | "--use-theme" | "--tui-mode" => next_is(at, |next| !next.starts_with('-')),
            _ if arg.starts_with("--") && !arg.contains('=') && !PI_PLAIN_FLAGS.contains(&arg) => {
                next_is(at, |next| !next.starts_with('-') && !next.starts_with('@'))
            }
            _ => false,
        };

        if takes_value {
            let slot = ["--provider", "--model", "--models"]
                .iter()
                .position(|flag| *flag == arg);
            if let Some(slot) = slot {
                found[slot] = Some(args[at + 1].clone());
            }
            at += 1;
        }
        at += 1;
    }
    found
}

/// The content of a file that is no larger than `max`; a larger one is an error.
fn read_at_most(path: &Path, max: u64) -> std::io::Result<Vec<u8>> {
    let mut content = Vec::new();
    File::open(path)?.take(max + 1).read_to_end(&mut content)?;
    if content.len() as u64 > max {
        return Err(ErrorKind::FileTooLarge.into());
    }
    Ok(content)
}

/// The `exp` claim of a JWT, from its payload (base64url, no padding).
fn jwt_expiry(token: &str) -> Option<u64> {
    let payload = base64_text(token.split('.').nth(1)?)?;
    serde_json::from_str::<Value>(&payload).ok()?["exp"].as_u64()
}

/// Read the codex or pi login file once, outside the box, make the agent's copy of it, and check
/// that its token would need no refresh during the run. The owner's own setting names the
/// folder, as it does when the owner runs the CLI. The agent gets the copy, never the owner's
/// file.
pub(super) fn login_file(agent: LoginFile, owner: &Path, start: &Start) -> Result<Login, Refusal> {
    let refuse = |cause| (NO_ACCOUNT, cause);
    let (dir_env, dir) = agent.names();
    let folder: PathBuf = setting(dir_env).unwrap_or_else(|| owner.join(dir));
    let content = match read_at_most(&folder.join("auth.json"), MAX_LOGIN_FILE) {
        Ok(content) => content,
        Err(error) => {
            return Err(refuse(match error.kind() {
                ErrorKind::NotFound => "agent login file is missing",
                ErrorKind::FileTooLarge => "agent login file is too large",
                _ => "agent login file could not be read",
            }));
        }
    };

    let login = serde_json::from_slice::<Value>(&content)
        .map_err(|_| refuse("agent login file is not JSON"))?;
    let (copy, expiry) = agent.agent_copy(&login, &folder, start).map_err(refuse)?;
    if expiry.is_some_and(|expiry| !outlives(expiry, start.limit_secs)) {
        return Err(refuse(
            "agent login token expires before the run's time limit",
        ));
    }

    Ok(Login::File {
        dir_env,
        dir,
        content: copy.to_string().into_bytes(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jwt_expiry_reads_the_exp_claim() {
        // {"alg":"none"} . {"exp":1797449654,"sub":"x"} . (no signature), joined here so the
        // source holds no whole token that a secret scan would flag.
        let header = "eyJhbGciOiJub25lIn0";
        let payload = "eyJleHAiOjE3OTc0NDk2NTQsInN1YiI6IngifQ";
        let token = [header, payload, ""].join(".");
        assert_eq!(jwt_expiry(&token), Some(1_797_449_654));
        assert_eq!(jwt_expiry("not-a-jwt"), None);
    }

    #[test]
    fn pi_args_reads_flags_as_pi_does() {
        // A flag's value is no flag, the last value counts, and `--` ends the flags.
        let command = [
            "pi",
            "--provider",
            "z",
            "--system-prompt",
            "--model",
            "--model",
            "a/x",
            "-p",
            "--provider",
            "b",
            "--",
            "--models",
            "c/y",
        ]
        .map(OsString::from);
        assert_eq!(
            pi_args(&command).map(|value| value.map(Cow::into_owned)),
            [Some("b".to_owned()), Some("a/x".to_owned()), None]
        );
    }
}
