//! The profile probe that each run start runs; `flow-wrap --check-agent-user`, which runs it in a
//! scratch run folder; and `flow-wrap --probe`, which runs three checks of the box there.

use super::*;

/// Start the agent's sandbox once with `/usr/bin/true` in `cwd`, before the gate, as the run will
/// start it: as the agent user, through the sudoers rule and the gate. So each run start proves
/// the user, the rule, the gate and the profile. It also fails when flow-wrap itself runs in a
/// sandbox, because Seatbelt cannot nest; a refusal here starts nothing and holds no tree slot.
/// The publish profile shares the base, so a nested flow-wrap fails here before it.
pub(super) fn probe(params: &[OsString], cwd: &Path) -> Result<(), Refusal> {
    let command = ["/usr/bin/true".into()];
    start_boxed(params, cwd, &command, Stdio::null(), PROBE_TIMEOUT)
}

/// Start `command` in the agent's sandbox as [`probe`] does, and wait up to `timeout` for it to
/// exit 0.
fn start_boxed(
    params: &[OsString],
    cwd: &Path,
    command: &[OsString],
    stdout: Stdio,
    timeout: Duration,
) -> Result<(), Refusal> {
    let mut start = sandboxed(PROFILE, params.to_vec());
    start.extend_from_slice(command);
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
        stdout,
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

    let waited = group::wait(child.id() as i32, Instant::now() + timeout);
    if !matches!(waited, Ok(Some(_))) {
        let _ = child.kill();
    }
    let _ = child.wait();

    let cause = match waited {
        Ok(Some(status)) if status.success() && released.is_ok() => return Ok(()),
        Ok(Some(status)) if user_refused(status.code()) || !as_owner && released.is_err() => {
            AGENT_USER_MISSING
        }
        Ok(Some(status)) => match status.code() {
            Some(SANDBOX_OS_ERROR) => SANDBOX_NOT_STARTED,
            Some(code) if code == i32::from(agent_user::CANNOT_EXECUTE) => {
                "sandbox-exec could not start in the run's work folder"
            }
            _ => "sandbox probe failed",
        },
        Ok(None) => "sandbox start did not finish in time",
        Err(_) => "sandbox-exec could not be run",
    };

    Err((NO_BOUNDARY, cause))
}

/// sandbox-exec's exit (EX_OSERR) when the kernel refuses its profile, as inside another sandbox,
/// and also when execvp of its command fails, such as when the profile refuses to run it.
const SANDBOX_OS_ERROR: i32 = 71;
const SANDBOX_NOT_STARTED: &str = "sandbox could not apply its profile or start its command; \
     flow-wrap may itself run inside a sandbox";

/// `flow-wrap --check-agent-user`: the run start's probe, in a scratch run folder.
pub(crate) fn check_agent_user(state: &Path) -> Result<(), &'static str> {
    // Any ports: /usr/bin/true opens none.
    let scratch = Scratch::make(state, "check-agent-user", 2, 1)?;
    probe(&scratch.params, &scratch.work).map_err(|(_, cause)| cause)
}

/// One check of `flow-wrap --probe`: its name, whether it passed, and what it saw.
pub(crate) struct BoxCheck {
    pub(crate) name: &'static str,
    pub(crate) ok: bool,
    pub(crate) seen: String,
}

/// The box's checks, in the box. Each line is `NAME VALUE`, and the script ends with success, so
/// a failed start is the only failure of the box.
const BOX_CHECKS: &str = r#"/usr/bin/curl -s -o /dev/null --max-time 5 "$1"; echo "paperclip $?"
echo "proxy $(/usr/bin/curl -s -o /dev/null -w '%{http_code}' --max-time 5 "$2")"
/bin/ls "$3" >/dev/null 2>&1; echo "keychain $?""#;
/// Two curl calls of up to 5 s each, and the box's start.
const BOX_CHECKS_TIMEOUT: Duration = Duration::from_secs(20);
/// curl's exit when it could not connect.
const CURL_NO_CONNECTION: &str = "7";

/// `flow-wrap --probe`: the agent profile, started as a run starts it, in a scratch run folder,
/// with the ports of `config.json`. Paperclip's port must refuse the connection, flow-proxy must
/// answer 401 with no bearer, and the owner's Keychain folder must not list.
pub(crate) fn box_probe(state: &Path) -> Result<Vec<BoxCheck>, &'static str> {
    let config: serde_json::Value = fs::read(state.join("config.json"))
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default();
    let url = |name: &str| config[name].as_str().map(|url| url.trim_end_matches('/'));
    let (Some(paperclip), Some(proxy)) = (url("paperclip_api_url"), url("agent_api_url")) else {
        return Err("config.json has no paperclip_api_url or agent_api_url");
    };
    let (Some(paperclip_port), Some(proxy_port)) = (port(paperclip), port(proxy)) else {
        return Err("paperclip_api_url or agent_api_url is not a loopback origin");
    };

    let scratch = Scratch::make(state, "probe", paperclip_port, proxy_port)?;
    let (owner, _) = owner_and_state(state)?;
    let seen = scratch.folder.path().join("probe.out");
    let out = fs::File::create(&seen).map_err(|_| "probe output could not be made")?;
    let command: Vec<OsString> = vec![
        "/bin/sh".into(),
        "-c".into(),
        BOX_CHECKS.into(),
        "probe".into(),
        format!("{paperclip}/api/health").into(),
        format!("{proxy}/api/agents/me").into(),
        owner.join("Library/Keychains").into(),
    ];
    start_boxed(
        &scratch.params,
        &scratch.work,
        &command,
        out.into(),
        BOX_CHECKS_TIMEOUT,
    )
    .map_err(|(_, cause)| cause)?;

    let text = fs::read_to_string(&seen).unwrap_or_default();
    let value = |name: &str| {
        text.lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(' '))
            .map(str::to_owned)
    };
    let check = |name, ok: fn(&str) -> bool, seen: fn(&str) -> String| {
        let found = value(name);
        BoxCheck {
            name,
            ok: found.as_deref().is_some_and(ok),
            seen: found.as_deref().map_or("no result".into(), seen),
        }
    };

    Ok(vec![
        check(
            "paperclip",
            |code| code == CURL_NO_CONNECTION,
            |code| match code {
                CURL_NO_CONNECTION => "could not connect".into(),
                code => format!("curl exit {code}; want no connection"),
            },
        ),
        check(
            "proxy",
            |status| status == "401",
            |status| match status {
                "000" => "no answer; want HTTP 401".into(),
                "401" => "HTTP 401".into(),
                status => format!("HTTP {status}; want 401"),
            },
        ),
        check(
            "keychain",
            |code| code != "0",
            |code| match code {
                "0" => "listed; want denied".into(),
                _ => "denied".into(),
            },
        ),
    ])
}

/// A scratch run folder under `homes` with the agent's folders, and the agent profile's
/// parameters for it. The folder goes in two passes when this drops, as a run's does.
struct Scratch {
    params: Vec<OsString>,
    work: PathBuf,
    folder: RunFolder,
}

impl Scratch {
    fn make(state: &Path, name: &str, paperclip: u16, proxy: u16) -> Result<Self, &'static str> {
        let (owner, state) = owner_and_state(state)?;
        let run = runfile::home(&state, &format!("{name}-{}", std::process::id()))
            .map_err(|_| "scratch run ID is invalid")?;
        let folder = RunFolder::make(&run).map_err(|(_, cause)| cause)?;
        let run = folder.path();

        let made =
            runfile::agent_folders(run).map(|dir| agent_dir(&dir).map_err(|(_, cause)| cause));
        let [work, home, tmp] = made;
        let (work, home, tmp) = (work?, home?, tmp?);
        let marker = runfile::box_marker(run);

        let own = own(&AgentPlaces {
            work: &work,
            home: &home,
            tmp: &tmp,
            login: None,
            marker: &marker,
            proxy,
        });
        let (rustup, mise) = tool_folders(&owner);
        let params = owner_params(&owner, (&rustup, &mise), paperclip, own.into());
        Ok(Self {
            params,
            work,
            folder,
        })
    }
}
