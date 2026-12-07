//! The profile probe that each run start runs, and `flow-wrap --check-agent-user`, which runs
//! it in a scratch run folder.

use super::*;

/// Start the agent's sandbox once with `/usr/bin/true` in `cwd`, before the gate, as the run will
/// start it: as the agent user, through the sudoers rule and the gate. So each run start proves
/// the user, the rule, the gate and the profile. It also fails when flow-wrap itself runs in a
/// sandbox, because Seatbelt cannot nest; a refusal here starts nothing and holds no tree slot.
/// The publish profile shares the base, so a nested flow-wrap fails here before it.
pub(super) fn probe(params: &[OsString], cwd: &Path) -> Result<(), Refusal> {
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

/// `flow-wrap --check-agent-user`: the run start's probe, in a scratch run folder under `homes`
/// that is removed in two passes after it, as a run's is.
pub(crate) fn check_agent_user(state: &Path) -> Result<(), &'static str> {
    let (owner, state) = owner_and_state(state)?;
    let run = runfile::home(&state, &format!("check-agent-user-{}", std::process::id()))
        .map_err(|_| "scratch run ID is invalid")?;
    let folder = RunFolder::make(&run).map_err(|(_, cause)| cause)?;
    let run = folder.path();

    let made = runfile::agent_folders(run).map(|dir| agent_dir(&dir).map_err(|(_, cause)| cause));
    let [work, home, tmp] = made;
    let (work, home, tmp) = (work?, home?, tmp?);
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
    let (rustup, mise) = tool_folders(&owner);
    let params = owner_params(&owner, (&rustup, &mise), 2, own.into());

    probe(&params, &work).map_err(|(_, cause)| cause)
}
