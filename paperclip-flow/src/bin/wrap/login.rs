//! The agent's login, read outside the box: claude's token from the account that `swarm accounts
//! pick` names, or the content of the login file of the codex account that it names or of pi's
//! one login file, which the agent gets as its own copy. A run that switches accounts reads the
//! next one here too.

use super::{
    boundary::{Agent, LOGIN_READ_TIMEOUT, Start},
    commands::{Refusal, refusal},
    start_env::{CODEX_HOME, PI_CODING_AGENT_DIR, setting},
};
use paperclip_flow::{
    agent_user::LOGIN_FILE,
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

/// `swarm accounts pick` loads the accounts within 2 s (account_pick_deadline) and may then
/// refresh their usage for up to 15 s (USAGE_PICK_REFRESH_TIMEOUT_SECONDS); 3 s more lets it
/// print its answer.
pub(super) const PICK_TIMEOUT: Duration = Duration::from_secs(20);
const MAX_PICK: u64 = 64 * 1024;
/// A claude Keychain item can hold more than the login, such as MCP logins.
const MAX_CLAUDE_LOGIN: u64 = 64 * 1024;
/// A codex or pi login file holds a few tokens.
const MAX_LOGIN_FILE: u64 = 64 * 1024;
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

/// codex's login folder setting, and its folder below a home.
pub(super) const CODEX_DIR: (&str, &str) = (CODEX_HOME, ".codex");
/// pi's login folder setting, and its folder below a home.
const PI_DIR: (&str, &str) = (PI_CODING_AGENT_DIR, ".pi/agent");

/// An account that this run has tried, and why it is out: each account is tried at most once.
pub(super) struct Tried {
    pub(super) name: String,
    pub(super) reset_unix_secs: Option<u64>,
    pub(super) why: Why,
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Why {
    /// An attempt on it hit its usage limit.
    Spent,
    /// Its token ends before the command's deadline plus TOKEN_MARGIN_SECS.
    LoginEndsTooSoon,
    /// Its login could not be read or used, for this cause.
    LoginUnusable(&'static str),
}

/// The Unix time that a new login must last until: `remaining_secs` of the command's time from
/// now, and the margin (Decision 8).
pub(super) fn lasts_until(remaining_secs: u64) -> u64 {
    unix_secs()
        .saturating_add(remaining_secs)
        .saturating_add(TOKEN_MARGIN_SECS)
}

/// The next account of `agent`, claude or codex, that `swarm accounts pick --skip <tried>...`
/// names, with its login, read outside the box by `deadline`. An account whose login cannot be
/// read, or ends before `lasts_until`, joins `tried`, and the pick runs again. None when the pick
/// names no account, or one already tried, so a `swarm` that ignores `--skip` cannot loop. The
/// pick and the read end as soon as `stopped` returns true, and no pass starts after it; the
/// caller's own stop check then names the outcome.
pub(super) fn next_login(
    agent: Agent,
    tried: &mut Vec<Tried>,
    lasts_until: u64,
    deadline: Instant,
    stopped: &dyn Fn() -> bool,
) -> Result<Option<(String, Login)>, Refusal> {
    loop {
        if stopped() {
            return Ok(None);
        }
        let pick = pick(agent, tried, deadline, stopped)?;
        // `auto` with no usable account picks name null, which means the CLI's own default login
        // (ADR 0081); an unattended run settles no_account instead.
        let Some(name) = pick["name"].as_str() else {
            return Ok(None);
        };
        if tried.iter().any(|tried| tried.name == name) {
            return Ok(None);
        }

        let read = match agent {
            Agent::Codex => codex_login(&pick),
            _ => claude_login(&pick, deadline, stopped),
        };
        let why = match read {
            Ok((login, expiry)) if expiry.is_none_or(|expiry| expiry >= lasts_until) => {
                return Ok(Some((name.to_owned(), login)));
            }
            Ok(_) => Why::LoginEndsTooSoon,
            Err(cause) => Why::LoginUnusable(cause),
        };

        tried.push(Tried {
            name: name.to_owned(),
            reset_unix_secs: None,
            why,
        });
    }
}

/// The answer of `swarm accounts pick` for `agent`, which leaves out each tried account.
fn pick(
    agent: Agent,
    tried: &[Tried],
    deadline: Instant,
    stopped: &dyn Fn() -> bool,
) -> Result<Value, Refusal> {
    let mut pick = Command::new("swarm");
    pick.args(["accounts", "pick", "--provider", agent.name(), "--json"]);
    // `--skip=NAME` keeps a name that starts with `-` a value.
    for tried in tried {
        pick.arg(format!("--skip={}", tried.name));
    }

    let deadline = deadline.min(Instant::now() + PICK_TIMEOUT);
    match group::output_until_stopped(&mut pick, deadline, MAX_PICK, stopped) {
        Ok((status, output)) if status.success() => serde_json::from_slice::<Value>(&output).ok(),
        _ => None,
    }
    .ok_or_else(|| {
        (
            NO_ACCOUNT,
            format!("{} account pick failed", agent.name()).into(),
        )
    })
}

/// The subscription token of the claude account that `pick` names, read by `deadline`, and its
/// expiry; or why that account's login cannot be used.
fn claude_login(
    pick: &Value,
    deadline: Instant,
    stopped: &dyn Fn() -> bool,
) -> Result<(Login, Option<u64>), &'static str> {
    // swarm owns the rule that names a claude account's Keychain item.
    let service = pick["keychain_service"]
        .as_str()
        .ok_or("account pick has no keychain_service")?;

    let deadline = deadline.min(Instant::now() + LOGIN_READ_TIMEOUT);
    let read = keychain::read_with(
        SECURITY.as_ref(),
        service,
        deadline,
        MAX_CLAUDE_LOGIN,
        stopped,
    );
    let login = read
        .ok()
        .flatten()
        .and_then(|login| serde_json::from_str::<Value>(&login).ok())
        .ok_or("account login could not be read")?;

    let oauth = &login["claudeAiOauth"];
    let token = oauth["accessToken"]
        .as_str()
        .filter(|token| !token.is_empty())
        .ok_or("account login has no token")?;
    let expires_millis = oauth["expiresAt"].as_u64().ok_or("token has no expiry")?;
    Ok((Login::Claude(token.to_owned()), Some(expires_millis / 1000)))
}

/// The agent's copy of the login file in the home of the codex account that `pick` names, and
/// its token's expiry; or why that account's login cannot be used.
fn codex_login(pick: &Value) -> Result<(Login, Option<u64>), &'static str> {
    let home = pick["home"]
        .as_str()
        .map(Path::new)
        .filter(|home| home.is_absolute())
        .ok_or("account pick has no home")?;
    let (copy, expiry) = read_login(&home.join(LOGIN_FILE)).and_then(|login| codex_copy(&login))?;
    let (dir_env, dir) = CODEX_DIR;
    let login = Login::File {
        dir_env,
        dir,
        content: copy.to_string().into_bytes(),
    };
    Ok((login, expiry))
}

/// The cause of a run with no account left: each tried account and why, and, when an account
/// hit its limit, the first reset.
pub(super) fn no_account_cause(agent: Agent, tried: &[Tried]) -> String {
    if tried.is_empty() {
        return format!("no {} account is usable", agent.name());
    }

    let now = unix_secs();
    let named: Vec<_> = tried
        .iter()
        .map(|tried| {
            let why = match (tried.why, tried.reset_unix_secs) {
                (Why::Spent, Some(reset)) => {
                    format!("limit, resets in {}", span(reset.saturating_sub(now)))
                }
                (Why::Spent, None) => "limit".to_owned(),
                (Why::LoginEndsTooSoon, _) => "login ends before the time limit".to_owned(),
                (Why::LoginUnusable(cause), _) => cause.to_owned(),
            };
            format!("{} ({why})", tried.name)
        })
        .collect();

    let spent: Vec<_> = tried
        .iter()
        .filter(|tried| tried.why == Why::Spent)
        .collect();
    let first = spent.iter().filter_map(|tried| tried.reset_unix_secs).min();
    let reset = match (spent.is_empty(), first) {
        (true, _) => String::new(),
        (false, Some(first)) => format!("; first reset in {}", span(first.saturating_sub(now))),
        (false, None) => "; reset time unknown".to_owned(),
    };

    format!(
        "no {} account is left: {}{reset}",
        agent.name(),
        named.join(", ")
    )
}

/// A time span in whole minutes, rounded up, such as `1 h 48 min`.
fn span(secs: u64) -> String {
    let minutes = secs.div_ceil(60);
    match (minutes / 60, minutes % 60) {
        (0, minutes) => format!("{minutes} min"),
        (hours, minutes) => format!("{hours} h {minutes} min"),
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

/// The provider that a pi command runs on, as pi 1.6 chooses it (paperclip_flow::pi) in the box.
/// A run whose provider pi would search for gets no login: the agent could need another
/// provider's. The box's pi reads its global settings from the login copy's folder, which holds
/// no settings.json, so it has no default provider. It merges the agent copy's
/// `.pi/settings.json` over them when it trusts the project, which flow-wrap cannot know, so a run
/// with no `--model` also refuses when that file may exist.
fn pi_run_provider(command: &[OsString], copy: &Path) -> Result<String, &'static str> {
    let [provider, model, models] = pi_args(command);

    let settings = || match copy.join(".pi/settings.json").symlink_metadata() {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(json!({})),
        _ => Err(
            "the work folder's .pi/settings.json may choose pi's provider; name it with --model provider/id",
        ),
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

/// The login file at `path` as JSON, or the cause of a refusal.
fn read_login(path: &Path) -> Result<Value, &'static str> {
    let content = read_at_most(path, MAX_LOGIN_FILE).map_err(|error| match error.kind() {
        ErrorKind::NotFound => "agent login file is missing",
        ErrorKind::FileTooLarge => "agent login file is too large",
        _ => "agent login file could not be read",
    })?;
    serde_json::from_slice::<Value>(&content).map_err(|_| "agent login file is not JSON")
}

/// Read the pi login file once, outside the box, make the agent's copy of it, and check that its
/// token would need no refresh during the run. The owner's own setting names the folder, as it
/// does when the owner runs pi. The agent gets the copy, never the owner's file. `copy` is the
/// agent's work folder, whose pi settings pi may read. The copy keeps only what pi needs to use
/// the current access token of the run's provider: the refresh token is empty, which pi 1.6
/// accepts, and no other provider's entry or key is in it. An API key login has no token to
/// refresh.
pub(super) fn pi_login(owner: &Path, copy: &Path, start: &Start) -> Result<Login, Refusal> {
    let refuse = |cause| refusal(NO_ACCOUNT, cause);
    let (dir_env, dir) = PI_DIR;
    let folder: PathBuf = setting(dir_env).unwrap_or_else(|| owner.join(dir));
    let login = read_login(&folder.join(LOGIN_FILE)).map_err(refuse)?;
    let (login_copy, expiry) = pi_copy(
        &login,
        &pi_run_provider(start.command, copy).map_err(refuse)?,
    )
    .map_err(refuse)?;
    if expiry.is_some_and(|expiry| expiry < lasts_until(start.limit_secs)) {
        return Err(refuse(
            "agent login token expires before the run's time limit",
        ));
    }

    Ok(Login::File {
        dir_env,
        dir,
        content: login_copy.to_string().into_bytes(),
    })
}
