//! The agent boundary: the Seatbelt profiles, the run's own folder, and the push. The agent's
//! login is in `login`.
//! Every check fails closed: a refusal starts nothing.

use super::{
    commands::{Gated, Refusal, release, spawn_gated},
    git,
    login::{Login, LoginFile, TOKEN_ENV, claude_login, login_file},
    places::{Places, places, tool_folders},
    start_env::{
        BUNDLE_INHERITED, GH_TOKEN, GITHUB_TOKEN, HOME, MISE_DATA_DIR, NO_PROXIES, PROXIES,
        PUSH_INHERITED, PublishEnv, RUSTUP_HOME, TMPDIR, gh_env, passed, setting,
    },
};
// The profiles are built into flow-wrap and given to sandbox-exec as text, so the binary and
// the profiles cannot differ. Each one is the shared base and its own part.
use paperclip_flow::{
    agent_user::{self, Rights},
    group,
    needs::NO_BOUNDARY,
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

#[path = "push_plan.rs"]
mod push_plan;
#[path = "run_folder.rs"]
mod run_folder;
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
        .map_err(|_| (NO_BOUNDARY, "run folder could not be made"))
}

/// A folder of the run that the agent user may change all of, but not move (Decision 6).
fn agent_dir(path: &Path) -> Result<PathBuf, Refusal> {
    let dir = private_dir(path)?;
    agent_user::grant(&dir, Rights::Full).map_err(|_| (NO_BOUNDARY, AGENT_USER_MISSING))?;
    Ok(dir)
}

/// The proxy URL, and Paperclip's port, which the profile denies.
fn proxy<'a>(start: &Start<'a>) -> Result<(&'a str, u16), Refusal> {
    let refuse = |cause| (NO_BOUNDARY, cause);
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
        (NO_BOUNDARY, "work folder could not be copied for the run")
    })?;

    // pi may read its settings in the agent's copy, so the login is read after the copy is made.
    let login = match start.agent {
        None => Login::None,
        Some(Agent::Claude) => claude_login(start.limit_secs)?,
        Some(Agent::Codex) => login_file(LoginFile::Codex, &places.owner, &copy, &start)?,
        Some(Agent::Pi) => login_file(LoginFile::Pi, &places.owner, &copy, &start)?,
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
    let shared = base_params(&places.owner, &places.rustup, &places.mise, paperclip);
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

    let own = own(&AgentPlaces {
        work: &work,
        home: &home,
        tmp: &tmp,
        login: login.as_deref(),
        marker: &marker,
        proxy: port(proxy_url).unwrap_or_default(),
    });
    params(places, paperclip, own.into())
}

/// The agent's copy of its codex or pi login file, in the run home.
fn login_copy(places: &Places, dir: &str) -> PathBuf {
    places.home().join(dir).join("auth.json")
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
pub(super) fn prepare(checked: Checked, command: &[OsString]) -> Result<Boundary, Refusal> {
    let places = &checked.places;
    let home = agent_dir(&places.home())?;
    let tmp = agent_dir(&places.tmp())?;
    // git refuses a repo that another user owns, and the owner made the copy; the agent's git
    // and the bundle step read this file through HOME.
    runfile::new_file(&home.join(".gitconfig"))
        .and_then(|mut config| {
            writeln!(config, "[safe]\n\tdirectory = {}", places.copy().display())
        })
        .map_err(|_| (NO_BOUNDARY, "the agent's git settings could not be made"))?;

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
                .map_err(|_| (NO_BOUNDARY, "login copy could not be made"))?;
            Some((*dir_env, folder.into_os_string()))
        }
    };

    // CARGO_HOME stays in the run home, so cargo's registry cache is writable.
    let fixed = [
        (HOME, home.into_os_string()),
        (TMPDIR, tmp.clone().into_os_string()),
        ("CLAUDE_CODE_TMPDIR", tmp.into_os_string()),
        (adapter_env::API_URL, checked.proxy_url.clone().into()),
        (RUSTUP_HOME, places.rustup.clone().into_os_string()),
        (MISE_DATA_DIR, places.mise.clone().into_os_string()),
    ];

    let passed_env = env::vars_os()
        .filter(|(name, _)| name.to_str().is_some_and(passed))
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
    })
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

/// Start the agent's sandbox once with `/usr/bin/true` in `cwd`, before the gate, as the run will
/// start it: as the agent user, through the sudoers rule and the gate. So each run start proves
/// the user, the rule, the gate and the profile. It also fails when flow-wrap itself runs in a
/// sandbox, because Seatbelt cannot nest; a refusal here starts nothing and holds no tree slot.
/// The publish profile shares the base, so a nested flow-wrap fails here before it.
fn probe(params: &[OsString], cwd: &Path) -> Result<(), Refusal> {
    let mut start = sandboxed(PROFILE, params.to_vec());
    start.push("/usr/bin/true".into());
    // sudo exits 1 when the rule or the user is missing, and the agent side refuses with its own
    // code; as the owner (the feature), neither runs.
    let as_owner = cfg!(feature = "same-user-agent");
    let refused = i32::from(agent_user::AGENT_REFUSED);
    let user_refused = |code: Option<i32>| !as_owner && (code == Some(1) || code == Some(refused));

    let spawned = spawn_gated(Gated {
        as_agent: true,
        command: &start,
        env: &[],
        cwd,
        stdin: Stdio::null(),
        stdout: Stdio::null(),
        stderr: Stdio::null(),
        fds: Vec::new(),
    });
    let Ok((mut child, mut gate)) = spawned else {
        let cause = if as_owner {
            "sandbox-exec could not be run"
        } else {
            AGENT_USER_MISSING
        };
        return Err((NO_BOUNDARY, cause));
    };
    let released = release(&mut gate);
    drop(gate);

    let waited = group::wait(child.id() as i32, Instant::now() + PROBE_TIMEOUT);
    if !matches!(waited, Ok(Some(_))) {
        let _ = child.kill();
    }
    let _ = child.wait();

    let cause = match waited {
        Ok(Some(status)) if status.success() && released.is_ok() => return Ok(()),
        Ok(Some(status)) if user_refused(status.code()) || !as_owner && released.is_err() => {
            AGENT_USER_MISSING
        }
        Ok(Some(_)) => SANDBOX_NESTED,
        Ok(None) => "sandbox start did not finish in time",
        Err(_) => "sandbox-exec could not be run",
    };
    Err((NO_BOUNDARY, cause))
}

const SANDBOX_NESTED: &str = "sandbox cannot start; flow-wrap may itself run inside a sandbox";
const AGENT_USER_MISSING: &str = "agent user is not set up; run agent-user.sh install";

/// `flow-wrap --check-agent-user`: the run start's probe, in a scratch run folder under `homes`
/// that is removed in two passes after it, as a run's is.
pub(super) fn check_agent_user(state: &Path) -> Result<(), &'static str> {
    let owner = setting(HOME)
        .and_then(|home| fs::canonicalize(home).ok())
        .ok_or("owner home is unknown")?;
    let state = fs::canonicalize(state).map_err(|_| "state folder is unavailable")?;
    let run = runfile::home(&state, &format!("check-agent-user-{}", std::process::id()))
        .map_err(|_| "scratch run ID is invalid")?;
    let folder = RunFolder::make(&run).map_err(|(_, cause)| cause)?;
    let run = folder.path();

    let made = [
        runfile::home_copy(run),
        runfile::agent_home(run),
        run.join("tmp"),
    ]
    .map(|dir| agent_dir(&dir).map_err(|(_, cause)| cause));
    let [work, home, tmp] = made;
    let (work, home, tmp) = (work?, home?, tmp?);
    let (rustup, mise) = tool_folders(&owner);
    let marker = runfile::box_marker(run);
    let own = own(&AgentPlaces {
        work: &work,
        home: &home,
        tmp: &tmp,
        login: None,
        marker: &marker,
        // Any port: /usr/bin/true opens none.
        proxy: 1,
    });
    let shared = base_params(&owner, &rustup, &mise, 2);
    let params = define(
        shared
            .into_iter()
            .chain(own)
            .map(|(name, value)| (name.to_owned(), value))
            .collect(),
    );
    probe(&params, &work).map_err(|(_, cause)| cause)
}
