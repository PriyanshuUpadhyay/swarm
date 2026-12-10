//! The setup row `accounts` (Phase 1b): for the routine agent's direct `--agent` or `--profile`
//! (resolved from static `swarm roles --json`), the account that serve's own `swarm accounts`
//! picks first, names only.

use super::{Env, Row, State};
use crate::{
    cli::{ACCOUNT_AGENTS, Agent, WrapTarget},
    group,
    profile::{MAX_ROLES, ProfileRunners, runners_in_roles},
};
use serde_json::Value;
use std::{process::Command, thread, time::Instant};

const MAX_ACCOUNTS: u64 = 1024 * 1024;

/// For the routine agent's `--agent` or `--profile` target: how many accounts are signed in, and
/// the one that swarm's pick (`auto`) names first; a run passes over it when its login cannot be
/// used. `ok` when the target has a usable runner, `needs_action` when none can start, and
/// `waiting` until the routine row reads the agent.
pub(super) fn accounts_row(
    env: &Env,
    target: Option<Option<&WrapTarget>>,
    deadline: Instant,
) -> Row {
    let row = |state, detail: String| Row::new("accounts", state, detail);
    let Some(target) = target else {
        return row(State::Waiting, "Set up the routine first".into());
    };

    // All swarm reads share half of the time left, so later rows keep theirs.
    let deadline = Instant::now() + deadline.saturating_duration_since(Instant::now()) / 2;
    let plan = match target {
        None => CheckPlan::empty(),
        Some(WrapTarget::Agent(agent)) => CheckPlan::for_agents(&[*agent]),
        Some(WrapTarget::Profile(profile)) => match resolve_profile(env, profile, deadline) {
            Ok(plan) => plan,
            Err(early) => return early,
        },
    };

    if plan.account_agents.is_empty() {
        return row(
            State::Ok,
            "The routine runs no claude or codex agent".into(),
        );
    }

    let lists = read_account_lists(env, &plan.account_agents, deadline);
    let outcome = evaluate_accounts(plan.account_agents, lists, plan.has_unaccounted_runner);
    row(outcome.state, outcome.detail)
}

struct CheckPlan {
    account_agents: Vec<&'static str>,
    has_unaccounted_runner: bool,
}

impl CheckPlan {
    fn empty() -> Self {
        Self {
            account_agents: Vec::new(),
            has_unaccounted_runner: false,
        }
    }

    fn for_agents(agents: &[Agent]) -> Self {
        let account_agents = ACCOUNT_AGENTS
            .into_iter()
            .filter(|name| agents.iter().any(|agent| agent.name() == *name))
            .collect();
        let has_unaccounted_runner = agents
            .iter()
            .any(|agent| !ACCOUNT_AGENTS.contains(&agent.name()));
        Self {
            account_agents,
            has_unaccounted_runner,
        }
    }
}

struct AccountOutcome {
    state: State,
    detail: String,
}

/// Read static profile config once (`swarm roles --json`, no network usage refresh) so signed-out
/// accounts still map to their provider and show the sign-in command.
fn resolve_profile(env: &Env, profile: &str, deadline: Instant) -> Result<CheckPlan, Row> {
    let mut cmd = Command::new(&env.swarm);
    cmd.args(["roles", "--json"]);
    let Some(all) = group::json_output_until_stopped(&mut cmd, deadline, MAX_ROLES, &|| false)
    else {
        return Err(Row::new(
            "accounts",
            State::Unavailable,
            "swarm roles could not be read",
        ));
    };

    match runners_in_roles(&all, profile) {
        ProfileRunners::Found(runners) => {
            let agents: Vec<_> = runners.into_iter().map(|runner| runner.agent).collect();
            Ok(CheckPlan::for_agents(&agents))
        }
        ProfileRunners::Unsupported => Err(Row::new(
            "accounts",
            State::NeedsAction,
            format!("profile {profile}: no runner supported by flow-wrap"),
        )),

        ProfileRunners::Missing => Err(Row::new(
            "accounts",
            State::NeedsAction,
            format!("profile {profile}: not defined in swarm roles"),
        )),
        ProfileRunners::Invalid => Err(Row::new(
            "accounts",
            State::Unavailable,
            "swarm roles could not be read",
        )),
    }
}

fn read_account_lists(env: &Env, agents: &[&str], deadline: Instant) -> Vec<Option<Value>> {
    let swarm = &env.swarm;

    thread::scope(|scope| {
        let reads: Vec<_> = agents
            .iter()
            .map(|agent| {
                thread::Builder::new().spawn_scoped(scope, move || {
                    let mut cmd = Command::new(swarm);
                    cmd.args(["accounts", "--provider", agent, "--json"]);
                    group::json_output_until_stopped(&mut cmd, deadline, MAX_ACCOUNTS, &|| false)
                })
            })
            .collect();

        reads
            .into_iter()
            .map(|read| read.ok()?.join().ok()?)
            .collect()
    })
}

fn evaluate_accounts(
    agents: Vec<&'static str>,
    lists: Vec<Option<Value>>,
    has_unaccounted_runner: bool,
) -> AccountOutcome {
    let (mut lines, mut logins) = (Vec::new(), Vec::new());
    let (mut usable, mut unread) = (has_unaccounted_runner, false);

    for (agent, list) in agents.into_iter().zip(lists) {
        let Some(list) = list else {
            unread = true;
            lines.push(format!("{agent}: the account list could not be read"));
            continue;
        };

        let signed_in = list["accounts"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|account| account["auth_state"] == "signed_in")
            .count();

        let Some(auto) = list["auto"].as_str() else {
            lines.push(format!(
                "{agent}: {signed_in} signed in, no account to start on"
            ));
            let revision = list["revision"].as_str().unwrap_or("REVISION");
            logins.push(format!(
                "sign one in: swarm accounts login --provider {agent} --name NAME --revision {revision} --json"
            ));
            continue;
        };

        usable = true;
        lines.push(format!(
            "{agent}: {signed_in} signed in, swarm picks {auto} first"
        ));
    }

    let (state, detail) = if usable {
        (State::Ok, lines.join("; "))
    } else if unread {
        (State::Unavailable, [lines, logins].concat().join("; "))
    } else {
        (State::NeedsAction, [lines, logins].concat().join("; "))
    };
    AccountOutcome { state, detail }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TempDir, executable};
    use serde_json::json;
    use std::{fs, path::Path, time::Duration};

    /// A setup of the accounts row test; see its table.
    type Case = (
        Env,
        Option<Option<WrapTarget>>,
        State,
        String,
        Option<&'static str>,
    );

    #[test]
    fn the_accounts_row_needs_an_account_to_start_on_for_each_agent_in_use() {
        let dir = TempDir::new();
        let swarm = dir.path().join("swarm");
        let calls = dir.path().join("calls");

        let claude = json!({"revision": "r1", "auto": "b", "accounts": [
            {"name": "a", "auth_state": "signed_in"},
            {"name": "b", "auth_state": "signed_in"},
            {"name": "c", "auth_state": "signed_out"},
        ]});
        let codex = json!({"revision": "r2", "auto": null, "accounts": []});

        executable(
            &swarm,
            &format!(
                "echo \"$3\" >> '{}'\ncase \"$*\" in\n\"accounts --provider claude --json\") echo '{claude}' ;;\n\"accounts --provider codex --json\") echo '{codex}' ;;\n*) exit 1 ;;\nesac\n",
                calls.display()
            ),
        );

        let env = |swarm: &Path| Env {
            swarm: swarm.into(),
            ..Env::for_state(Path::new("/nonexistent/flow"))
        };
        let agent_target = |agent: Agent| Some(Some(WrapTarget::Agent(agent)));
        let claude_line = "claude: 2 signed in, swarm picks b first";
        let codex_line = "codex: 0 signed in, no account to start on; sign one in: swarm accounts login --provider codex --name NAME --revision r2 --json";

        // (env, the routine's target, state, detail, the lists read).
        let cases: [Case; 6] = [
            (
                env(&swarm),
                None,
                State::Waiting,
                "Set up the routine first".into(),
                Some(""),
            ),
            (
                env(&swarm),
                Some(None),
                State::Ok,
                "The routine runs no claude or codex agent".into(),
                Some(""),
            ),
            (
                env(&swarm),
                agent_target(Agent::Pi),
                State::Ok,
                "The routine runs no claude or codex agent".into(),
                Some(""),
            ),
            (
                env(&swarm),
                agent_target(Agent::Claude),
                State::Ok,
                claude_line.into(),
                Some("claude\n"),
            ),
            (
                env(&swarm),
                agent_target(Agent::Codex),
                State::NeedsAction,
                codex_line.into(),
                Some("codex\n"),
            ),
            (
                env(Path::new("/usr/bin/false")),
                agent_target(Agent::Claude),
                State::Unavailable,
                "claude: the account list could not be read".into(),
                Some(""),
            ),
        ];

        for (env, target, state, detail, read) in cases {
            let _ = fs::remove_file(&calls);
            let deadline = Instant::now() + Duration::from_secs(10);
            let row = accounts_row(&env, target.as_ref().map(Option::as_ref), deadline);
            assert_eq!((row.state, row.detail), (state, detail), "{target:?}");

            if let Some(read) = read {
                let calls = fs::read_to_string(&calls).unwrap_or_default();
                assert_eq!(calls, read, "{target:?}");
            }
        }
    }
}
