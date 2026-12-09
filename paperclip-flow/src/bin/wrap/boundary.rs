//! The agent boundary: the Seatbelt profiles, the run's own folder, and the push. The agent's
//! login is in `login`.
//! Every check fails closed: a refusal starts nothing.

use super::{
    commands::{Gated, Refusal, refusal, release, spawn_gated},
    git,
    login::{Login, TOKEN_ENV, Tried, lasts_until, next_login, no_account_cause, pi_login},
    places::{Places, owner_and_state, places, tool_folders},
    start_env::{
        BUNDLE_INHERITED, GH_TOKEN, GITHUB_TOKEN, HOME, MISE_DATA_DIR, NO_PROXIES, PROXIES,
        PUSH_INHERITED, PublishEnv, RUSTUP_HOME, TMPDIR, gh_env, passed,
    },
};
// The profiles are built into flow-wrap and given to sandbox-exec as text, so the binary and
// the profiles cannot differ. Each one is the shared base and its own part.
use paperclip_flow::{
    agent_user::{self, LOGIN_FILE, Rights},
    cli::ACCOUNT_AGENTS,
    group,
    needs::{NO_ACCOUNT, NO_BOUNDARY},
    paperclip::{Client, adapter_env, loopback_origin},
    runfile,
    sandbox::{
        AGENT_PROFILE as PROFILE, AgentPlaces, BASE_PROFILE, PUBLISH_PART, agent_params as own,
        base_params,
    },
};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, DirBuilder},
    io::{self, Write},
    os::unix::fs::DirBuilderExt,
    path::{Path, PathBuf},
    process::Stdio,
    time::{Duration, Instant},
};

#[path = "probe.rs"]
mod probe;
#[path = "push_plan.rs"]
mod push_plan;
#[path = "run_folder.rs"]
mod run_folder;
use probe::probe;
pub(super) use probe::{BoxCheck, box_probe, check_agent_user};
pub(super) use push_plan::{Push, push_plan};
pub(super) use run_folder::RunFolder;

pub(super) use paperclip_flow::agent_user::SANDBOX_EXEC;
/// One read of a login outside the box: a Keychain item, or `gh auth token`.
pub(super) const LOGIN_READ_TIMEOUT: Duration = Duration::from_secs(5);
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const PROXY_TIMEOUT: Duration = Duration::from_secs(2);

/// The agents and their `--agent` names, in one list.
macro_rules! agents {
    ($($variant:ident => $name:literal),+ $(,)?) => {
        #[derive(Clone, Copy, PartialEq)]
        pub(super) enum Agent {
            $($variant),+
        }

        pub(super) const AGENTS: [Agent; [$($name),+].len()] = [$(Agent::$variant),+];

        impl Agent {
            pub(super) fn name(self) -> &'static str {
                match self {
                    $(Agent::$variant => $name),+
                }
            }
        }
    };
}

agents!(Claude => "claude", Codex => "codex", Pi => "pi");

impl Agent {
    pub(super) fn parse(name: &str) -> Option<Self> {
        AGENTS.into_iter().find(|agent| agent.name() == name)
    }
}

/// The gated command under `sandbox-exec`, the child's whole environment, the publish steps,
/// and the run folder.
pub(super) struct Boundary {
    pub(super) command: Vec<OsString>,
    pub(super) env: Vec<(OsString, OsString)>,
    pub(super) publish: Publish,
    pub(super) folder: RunFolder,
    /// The claude or codex account of the first attempt, which the account switch starts from.
    pub(super) account: Option<Account>,
}

/// A claude or codex run's account, and the accounts that the run tried before it.
pub(super) struct Account {
    pub(super) agent: Agent,
    pub(super) name: String,
    pub(super) tried: Vec<Tried>,
}

/// What the publish steps need (owner decisions m13 and m15): the bundle step's start in the
/// agent profile, and the fixed push.
pub(super) struct Publish {
    /// `sandbox-exec` with the agent profile, to put before the bundle step.
    pub(super) bundler: Vec<OsString>,
    /// The bundle step's whole environment: the agent's home and temp folder, PATH, LANG and the
    /// run's git identity, and no secret, such as the claude token or the run's Paperclip key.
    pub(super) bundle_env: Vec<(OsString, OsString)>,
    /// The run folder, whose box marker tells the processes of the agent's box apart from every
    /// other process.
    pub(super) run: PathBuf,
    /// The agent's copy of the trusted clone, where the command and the bundle step start.
    pub(super) copy: PathBuf,
    pub(super) bundle: PathBuf,
    /// Where the bundle step writes its errors, which a failed run reports.
    pub(super) bundle_errors: PathBuf,
    /// The copy's commit before the agent started, which the bundle leaves out.
    pub(super) base: Option<String>,
    pub(super) push: Push,
}

pub(super) struct Start<'a> {
    pub(super) state: &'a Path,
    pub(super) run_id: &'a str,
    pub(super) work: &'a Path,
    pub(super) agent: Option<Agent>,
    pub(super) limit_secs: u64,
    pub(super) paperclip_url: &'a str,
    pub(super) proxy_url: Option<&'a str>,
    pub(super) publish_port: Option<u16>,
    pub(super) publish_env: &'a PublishEnv,
    /// The agent's command, which may name pi's provider.
    pub(super) command: &'a [OsString],
}

/// Every check that needs no lock: the places, the proxy, the agent's copy, the agent's login,
/// and one start of the profile. It runs before the wrapper takes a lock, because the proxy
/// check and the account pick call the network, and the probe and the copy start processes.
pub(super) struct Checked {
    places: Places,
    /// The work folder as Paperclip names it, which may not be its real path.
    work_named: PathBuf,
    proxy_url: String,
    paperclip_url: String,
    paperclip: u16,
    login: Login,
    account: Option<Account>,
    publish_port: Option<u16>,
    publish_env: PublishEnv,
    folder: RunFolder,
    /// The copy's commit before the agent starts.
    base: Option<String>,
    /// The git identity of the agent and the bundle step.
    identity: git::Identity,
}

pub(super) fn port(url: &str) -> Option<u16> {
    loopback_origin(url).ok().map(|address| address.port())
}

fn private_dir(path: &Path) -> Result<PathBuf, Refusal> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)
        .and_then(|()| fs::canonicalize(path))
        .map_err(|_| refusal(NO_BOUNDARY, "run folder could not be made"))
}

/// A folder of the run that the agent user may change all of, but not move (Decision 6).
fn agent_dir(path: &Path) -> Result<PathBuf, Refusal> {
    let dir = private_dir(path)?;
    agent_user::grant(&dir, Rights::Full).map_err(grant_refused)?;
    Ok(dir)
}

/// A missing agent user names its fix; any other failure of a grant is chmod's.
fn grant_refused(error: io::Error) -> Refusal {
    let cause = if error.kind() == io::ErrorKind::NotFound {
        agent_user::MISSING
    } else {
        "the agent user's folder rights could not be set"
    };
    refusal(NO_BOUNDARY, cause)
}

/// The proxy URL, and Paperclip's port, which the profile denies.
fn proxy<'a>(start: &Start<'a>) -> Result<(&'a str, u16), Refusal> {
    let refuse = |cause| refusal(NO_BOUNDARY, cause);
    let url = start
        .proxy_url
        .ok_or(refuse("config.json has no agent_api_url string"))?;
    let (Some(proxy), Some(paperclip)) = (port(url), port(start.paperclip_url)) else {
        return Err(refuse(
            "agent_api_url or the Paperclip address is not a loopback origin",
        ));
    };
    if proxy == paperclip {
        return Err(refuse("agent_api_url is Paperclip's own address"));
    }

    // Build-plan Decision 4: with no proxy the agent could reach no Paperclip at all.
    if !Client::answers(url, Instant::now() + PROXY_TIMEOUT) {
        return Err(refuse("agent_api_url does not answer"));
    }
    Ok((url, paperclip))
}

/// The place and proxy checks, the agent's copy of the trusted clone in a new run folder, and
/// then the login check, the profile probe and the read of the owner's git identity, which runs
/// git outside the box (see `git::identity`). The copy's own HEAD is the base that the bundle
/// leaves out, so a trusted clone that moves meanwhile cannot make the two differ.
pub(super) fn check(start: Start) -> Result<Checked, Refusal> {
    let places = places(&start)?;
    let (proxy_url, paperclip) = proxy(&start)?;

    let folder = RunFolder::make(&places.run)?;
    let deadline = Instant::now() + Duration::from_secs(start.limit_secs);
    // The copy is made empty with the agent user's rights first, so every file of the clone
    // inherits them.
    let copy = agent_dir(&runfile::home_copy(folder.path()))?;
    let copied =
        git::clone(&places.work, &copy, deadline).and_then(|()| git::head(&copy, deadline));
    let base = copied.map_err(|error| {
        eprintln!("flow-wrap: the work folder could not be copied ({error})");
        refusal(NO_BOUNDARY, "work folder could not be copied for the run")
    })?;

    // pi may read its settings in the agent's copy, so the login is read after the copy is made.
    // An account whose token ends too soon is skipped, and the run starts on the next one.
    let (login, account) = match start.agent {
        None => (Login::None, None),
        Some(agent) if ACCOUNT_AGENTS.contains(&agent.name()) => {
            let mut tried = Vec::new();
            let lasts = lasts_until(start.limit_secs);
            match next_login(agent, &mut tried, lasts, deadline, &|| false)? {
                Some((name, login)) => (login, Some(Account { agent, name, tried })),
                None => return Err((NO_ACCOUNT, no_account_cause(agent, &tried).into())),
            }
        }
        Some(_) => (pi_login(&places.owner, &copy, &start)?, None),
    };

    let paths = (proxy_url, &places);
    probe(&agent_params(paths, paperclip, &login), &copy)?;
    let identity = git::identity(&places.owner, &places.work);

    Ok(Checked {
        places,
        work_named: start.work.to_owned(),
        proxy_url: proxy_url.trim_end_matches('/').to_owned(),
        paperclip_url: start.paperclip_url.trim_end_matches('/').to_owned(),
        paperclip,
        login,
        account,
        publish_port: start.publish_port,
        publish_env: start.publish_env.clone(),
        folder,
        base,
        identity,
    })
}

/// `-D NAME=value` for each pair.
fn define(params: Vec<(String, OsString)>) -> Vec<OsString> {
    params
        .into_iter()
        .flat_map(|(name, value)| {
            let mut param = OsString::from(format!("{name}="));
            param.push(value);
            ["-D".into(), param]
        })
        .collect()
}

/// The parameters of both profiles, and then `extra`.
fn params(places: &Places, paperclip: u16, extra: Vec<(&str, OsString)>) -> Vec<OsString> {
    let tools = (places.rustup.as_path(), places.mise.as_path());
    owner_params(&places.owner, tools, paperclip, extra)
}

/// The parameters of both profiles for the owner home and its rustup and mise folders, and then
/// `extra`.
fn owner_params(
    owner: &Path,
    (rustup, mise): (&Path, &Path),
    paperclip: u16,
    extra: Vec<(&str, OsString)>,
) -> Vec<OsString> {
    let shared = base_params(owner, rustup, mise, paperclip);
    let pairs = shared.into_iter().chain(extra);
    define(
        pairs
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    )
}

fn agent_params(
    (proxy_url, places): (&str, &Places),
    paperclip: u16,
    login: &Login,
) -> Vec<OsString> {
    let login = match login {
        Login::File { dir, .. } => Some(login_copy(places, dir)),
        Login::None | Login::Claude(_) => None,
    };
    let (work, home, tmp, marker) = (places.copy(), places.home(), places.tmp(), places.marker());

    let own = AgentPlaces {
        work: &work,
        home: &home,
        tmp: &tmp,
        login: login.as_deref(),
        marker: &marker,
        proxy: port(proxy_url).unwrap_or_default(),
    };
    let tools = (places.rustup.as_path(), places.mise.as_path());
    box_params(&places.owner, tools, paperclip, &own)
}

/// The agent profile's parameters: the shared ones for the owner home and its rustup and mise
/// folders, and then the run's own places.
fn box_params(
    owner: &Path,
    tools: (&Path, &Path),
    paperclip: u16,
    places: &AgentPlaces,
) -> Vec<OsString> {
    owner_params(owner, tools, paperclip, own(places).into())
}

/// The agent's copy of its codex or pi login file, in the run home.
fn login_copy(places: &Places, dir: &str) -> PathBuf {
    places.home().join(dir).join(LOGIN_FILE)
}

impl Checked {
    /// A value that names Paperclip, such as the tool gateway's URL, names flow-proxy instead.
    fn through_proxy(&self, value: OsString) -> OsString {
        match value
            .to_str()
            .and_then(|text| text.strip_prefix(&self.paperclip_url))
        {
            Some(rest) if rest.is_empty() || rest.starts_with('/') => {
                format!("{}{rest}", self.proxy_url).into()
            }
            _ => value,
        }
    }

    /// A workspace path in the trusted clone names the same place in the agent's copy.
    fn through_copy(&self, value: OsString) -> OsString {
        let path = Path::new(&value);
        let real = fs::canonicalize(path).ok();
        let inside = [&self.places.work, &self.work_named]
            .into_iter()
            .flat_map(|work| {
                [Some(path), real.as_deref()].map(|path| path?.strip_prefix(work).ok())
            })
            .flatten()
            .next();
        match inside {
            Some(rest) if rest.as_os_str().is_empty() => self.places.copy().into(),
            Some(rest) => self.places.copy().join(rest).into(),
            None => value,
        }
    }
}

/// Make the run's home, temp folder and login link, and build the command. It runs under the
/// run lock.
pub(super) fn prepare(
    checked: Checked,
    issue_id: Option<&str>,
    command: &[OsString],
) -> Result<Boundary, Refusal> {
    let places = &checked.places;
    // `check` made the work folder, the first agent folder, before the clone into it.
    let [_, home, tmp] = runfile::agent_folders(&places.run);
    let home = agent_dir(&home)?;
    let tmp = agent_dir(&tmp)?;

    // git refuses a repo that another user owns, and the owner made the copy; the agent's git
    // and the bundle step read this file through HOME.
    let refuse_config = || refusal(NO_BOUNDARY, "the agent's git settings could not be made");
    let copy = git_quoted(&places.copy()).ok_or_else(refuse_config)?;
    runfile::new_file(&home.join(".gitconfig"))
        .and_then(|mut config| writeln!(config, "[safe]\n\tdirectory = {copy}"))
        .map_err(|_| refuse_config())?;

    let login = match &checked.login {
        Login::None => None,
        Login::Claude(token) => Some((TOKEN_ENV, OsString::from(token))),
        Login::File {
            dir_env,
            dir,
            content,
        } => {
            let folder = private_dir(&home.join(dir))?;

            let copy = login_copy(places, dir);
            runfile::new_file(&copy)
                .and_then(|mut file| file.write_all(content))
                .and_then(|()| agent_user::grant(&copy, Rights::ReadOnly))
                .map_err(|_| refusal(NO_BOUNDARY, "login copy could not be made"))?;
            Some((*dir_env, folder.into_os_string()))
        }
    };

    // Paperclip's process adapter does not export PAPERCLIP_TASK_ID; fill it from the run's
    // issue so boxed CLIs can read and comment through flow-proxy.
    let task_id = issue_id
        .filter(|id| !id.is_empty())
        .map(|id| (adapter_env::TASK_ID, OsString::from(id)));

    // CARGO_HOME stays in the run home, so cargo's registry cache is writable.
    // macOS zsh ignores TMPDIR for heredocs and uses TMPPREFIX (default /tmp/zsh).
    let fixed = [
        (HOME, home.into_os_string()),
        (TMPDIR, tmp.clone().into_os_string()),
        ("TMPPREFIX", tmp.join("zsh").into_os_string()),
        ("CLAUDE_CODE_TMPDIR", tmp.into_os_string()),
        (adapter_env::API_URL, checked.proxy_url.clone().into()),
        (RUSTUP_HOME, places.rustup.clone().into_os_string()),
        (MISE_DATA_DIR, places.mise.clone().into_os_string()),
    ];

    let has_task_id = task_id.is_some();
    let passed_env = env::vars_os()
        .filter(move |(name, _)| {
            name.to_str()
                .is_some_and(|name| passed(name) && !(has_task_id && name == adapter_env::TASK_ID))
        })
        .map(|(name, value)| {
            let value = checked.through_proxy(value);
            let workspace = name
                .to_str()
                .is_some_and(|name| name.starts_with(adapter_env::WORKSPACE_PREFIX));
            let value = if workspace {
                checked.through_copy(value)
            } else {
                value
            };
            (name, value)
        });

    let identity = checked
        .identity
        .env()
        .map(|(name, value)| (OsString::from(name), OsString::from(value)));
    let env: Vec<_> = passed_env
        .chain(
            fixed
                .into_iter()
                .chain(task_id)
                .chain(login)
                .map(|(name, value)| (name.into(), value)),
        )
        .chain(identity.clone())
        .collect();

    let paths = (checked.proxy_url.as_str(), places);
    let agent_params = agent_params(paths, checked.paperclip, &checked.login);

    let publish_tmp = private_dir(&places.publish_tmp())?;
    let push = push_plan(
        places,
        checked.paperclip,
        checked.publish_port,
        &checked.publish_env,
        &publish_tmp,
    );

    let bundle_env = BUNDLE_INHERITED
        .iter()
        .filter_map(|name| Some((OsString::from(name), env::var_os(name)?)))
        .chain(
            [(HOME, places.home()), (TMPDIR, places.tmp())]
                .map(|(name, path)| (name.into(), path.into())),
        )
        .chain(identity)
        .collect();

    let publish = Publish {
        bundler: sandboxed(PROFILE, agent_params.clone()),
        bundle_env,
        run: places.run.clone(),
        copy: places.copy(),
        bundle: places.bundle(),
        bundle_errors: places.bundle_errors(),
        base: checked.base,
        push,
    };

    let mut gated = sandboxed(PROFILE, agent_params);
    gated.extend(command.iter().cloned());

    Ok(Boundary {
        command: gated,
        env,
        publish,
        folder: checked.folder,
        account: checked.account,
    })
}

/// A path as a quoted git config value, so a `#`, `;` or blank in it stays part of it. A path
/// that holds a line break, or that is no UTF-8, gets none.
fn git_quoted(path: &Path) -> Option<String> {
    let text = path.to_str().filter(|text| !text.contains('\n'))?;
    Some(format!(
        "\"{}\"",
        text.replace('\\', "\\\\").replace('"', "\\\"")
    ))
}

/// `sandbox-exec` with `profile` and `params`, ready for a command. `--` ends sandbox-exec's
/// options, so a command that starts with `-` cannot set a parameter.
fn sandboxed(profile: &str, params: Vec<OsString>) -> Vec<OsString> {
    [SANDBOX_EXEC.into(), "-p".into(), profile.into()]
        .into_iter()
        .chain(params)
        .chain([OsString::from("--")])
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The lib's ACCOUNT_AGENTS and the `agents!` list above name the agents by hand, so a
    /// rename on one side would leave a switch that never starts.
    #[test]
    fn each_account_agent_is_an_agent_with_a_login_pick() {
        for name in ACCOUNT_AGENTS {
            let switched = matches!(Agent::parse(name), Some(Agent::Claude | Agent::Codex));
            assert!(switched, "{name}");
        }
    }
}
