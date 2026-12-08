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
        .map_err(|cause| (NO_BOUNDARY, cause.into()))
}

/// Start `command` in the agent's sandbox as [`probe`] does, and wait up to `timeout` for it to
/// exit 0, or the cause of the failure.
fn start_boxed(
    params: &[OsString],
    cwd: &Path,
    command: &[OsString],
    stdout: Stdio,
    timeout: Duration,
) -> Result<(), &'static str> {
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
            agent_user::MISSING
        };
        return Err(cause);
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
            agent_user::MISSING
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

    Err(cause)
}

/// sandbox-exec's exit (EX_OSERR) when the kernel refuses its profile, as inside another sandbox,
/// and also when execvp of its command fails, such as when the profile refuses to run it.
const SANDBOX_OS_ERROR: i32 = 71;
const SANDBOX_NOT_STARTED: &str = "sandbox could not apply its profile or start its command; \
     flow-wrap may itself run inside a sandbox";

/// `flow-wrap --check-agent-user`: the run start's probe, in a scratch run folder.
pub(crate) fn check_agent_user(state: &Path) -> Result<(), &'static str> {
    // Any ports: /usr/bin/true opens none.
    let mut scratch = Scratch::make(state, "check-agent-user", 2, 1)?;
    let command = ["/usr/bin/true".into()];
    let started = start_boxed(
        &scratch.params,
        &scratch.work,
        &command,
        Stdio::null(),
        PROBE_TIMEOUT,
    );
    scratch.started(started)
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
/bin/cat "$3" >/dev/null 2>&1; echo "owner-file $?""#;
/// Two curl calls of up to 5 s each, and the box's start.
const BOX_CHECKS_TIMEOUT: Duration = Duration::from_secs(20);
/// The owner side's curl to Paperclip (`--max-time 5`) before the box starts.
const OWNER_CURL_TIMEOUT: Duration = Duration::from_secs(6);
/// curl's exit when it could not connect.
const CURL_NO_CONNECTION: &str = "7";
/// A file of the owner in the scratch run folder, outside the box's own folders, that the agent
/// user may read by an ACL entry.
const OWNER_FILE: &str = "owner-file";

/// `flow-wrap --probe`: the agent profile, started as a run starts it, in a scratch run folder,
/// with the ports of `config.json`. Paperclip's port must refuse the connection that the owner
/// side made just before, flow-proxy must answer 401 with no bearer, and the owner file must not
/// read. The agent user could read that file without the box, so only the profile blocks it; a
/// path such as `~/Library/Keychains` would prove nothing, as the agent user cannot pass through
/// `~/Library` at all.
pub(crate) fn box_probe(state: &Path) -> Result<Vec<BoxCheck>, &'static str> {
    let (paperclip, proxy) = addresses(state)?;
    let (Some(paperclip_port), Some(proxy_port)) = (port(&paperclip), port(&proxy)) else {
        return Err("paperclip_api_url or agent_api_url is not a loopback origin");
    };
    let health = format!("{paperclip}/api/health");

    let mut scratch = Scratch::make(state, "probe", paperclip_port, proxy_port)?;
    let run = scratch.folder.path().to_owned();
    let owner_file = run.join(OWNER_FILE);
    fs::write(&owner_file, "probe\n")
        .and_then(|()| agent_user::grant(&owner_file, Rights::ReadOnly))
        .map_err(|_| "probe file could not be made")?;
    let seen = run.join("probe.out");
    let out = fs::File::create(&seen).map_err(|_| "probe output could not be made")?;

    let paperclip_answers = owner_reaches(&health);
    let command: Vec<OsString> = vec![
        "/bin/sh".into(),
        "-c".into(),
        BOX_CHECKS.into(),
        "probe".into(),
        health.into(),
        format!("{proxy}/api/agents/me").into(),
        owner_file.into(),
    ];

    let started = start_boxed(
        &scratch.params,
        &scratch.work,
        &command,
        out.into(),
        BOX_CHECKS_TIMEOUT,
    );
    scratch.started(started)?;

    let text = fs::read_to_string(&seen).unwrap_or_default();
    Ok(box_checks(&text, paperclip_answers))
}

/// Paperclip's and flow-proxy's addresses. Only these two fields are read, not the whole
/// `runfile::Config`, because the `box` row runs once both are saved, before the fields that a
/// run needs.
fn addresses(state: &Path) -> Result<(String, String), &'static str> {
    let config: serde_json::Value = fs::read(state.join("config.json"))
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default();
    let url = |name: &str| {
        config[name]
            .as_str()
            .map(|url| url.trim_end_matches('/').to_owned())
    };

    match (url("paperclip_api_url"), url("agent_api_url")) {
        (Some(paperclip), Some(proxy)) => Ok((paperclip, proxy)),
        _ => Err("config.json has no paperclip_api_url or agent_api_url"),
    }
}

/// Whether the owner side gets any HTTP answer from `url`.
fn owner_reaches(url: &str) -> bool {
    let mut command = std::process::Command::new("/usr/bin/curl");
    command
        .args(["-s", "-o", "/dev/null", "--max-time", "5", url])
        .env_clear();
    let answered = group::output_until(&mut command, Instant::now() + OWNER_CURL_TIMEOUT, 1024);
    matches!(answered, Ok((status, _)) if status.success())
}

/// The three checks from the box's lines. The paperclip check counts only when the owner side
/// reached Paperclip just before: else a closed port and the profile's deny look the same.
fn box_checks(text: &str, paperclip_answers: bool) -> Vec<BoxCheck> {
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

    let paperclip = check(
        "paperclip",
        |code| code == CURL_NO_CONNECTION,
        |code| match code {
            CURL_NO_CONNECTION => "could not connect".into(),
            code => format!("curl exit {code}; want no connection"),
        },
    );
    let not_proved = BoxCheck {
        name: "paperclip",
        ok: false,
        seen: "not proved: Paperclip does not answer".into(),
    };

    let paperclip = if paperclip_answers {
        paperclip
    } else {
        not_proved
    };

    let proxy = check(
        "proxy",
        |status| status == "401",
        |status| match status {
            "000" => "no answer; want HTTP 401".into(),
            "401" => "HTTP 401".into(),
            status => format!("HTTP {status}; want 401"),
        },
    );

    let owner_file = check(
        "owner-file",
        |code| code != "0",
        |code| match code {
            "0" => "read; want denied".into(),
            _ => "denied".into(),
        },
    );

    vec![paperclip, proxy, owner_file]
}

/// A scratch run folder under `homes` with the agent's folders, and the agent profile's
/// parameters for it. The folder goes in two passes when this drops, as a run's does.
/// The cause of a refused scratch folder; the folder steps refuse only with fixed text.
fn fixed_cause((_, cause): Refusal) -> &'static str {
    match cause {
        Cow::Borrowed(cause) => cause,
        Cow::Owned(_) => "scratch run folder could not be made",
    }
}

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
        let folder = RunFolder::make(&run).map_err(fixed_cause)?;
        let run = folder.path();

        let made = runfile::agent_folders(run).map(|dir| agent_dir(&dir).map_err(fixed_cause));
        let [work, home, tmp] = made;
        let (work, home, tmp) = (work?, home?, tmp?);
        let marker = runfile::box_marker(run);
        let places = AgentPlaces {
            work: &work,
            home: &home,
            tmp: &tmp,
            login: None,
            marker: &marker,
            proxy,
        };

        let (rustup, mise) = tool_folders(&owner);
        let params = box_params(&owner, (&rustup, &mise), paperclip, &places);
        Ok(Self {
            params,
            work,
            folder,
        })
    }

    /// The result of the box's start. When sudo or the agent side refused it, before the gate
    /// opened or with sudo's or the agent side's own exit, no box ran, so the owner removes the
    /// folder alone and no retry keeps it.
    fn started(&mut self, started: Result<(), &'static str>) -> Result<(), &'static str> {
        started.inspect_err(|cause| {
            if *cause == agent_user::MISSING {
                self.folder.no_box_started();
            }
        })
    }
}
