//! The setup row `accounts` (Phase 1b): for the routine agent's direct `--agent` or `--profile`
//! (resolved from static `swarm roles --json`), the account that serve's own `swarm accounts`
//! picks first, names only.

use super::{Env, Row, State, routine::RoutineTarget};
use crate::{
    cli::{ACCOUNT_AGENTS, Agent, WrapTarget},
    group,
    profile::{MAX_ROLES, ProfileRunners, runners_in_roles},
};
use serde_json::Value;
use std::{thread, time::Instant};

const ROW: &str = "accounts";
const MAX_ACCOUNTS: u64 = 1024 * 1024;

/// For each referenced `claude` or `codex` provider of the routine agent's `--agent` or
/// `--profile`: how many accounts are signed in, and the one that swarm's pick (`auto`) names
/// first; a run passes over it when its login cannot be used. `ok` when each referenced provider
/// has one (or when the routine runs neither), `needs_action` when any has none, and `waiting`
/// until the routine row reads the agent.
pub(super) fn accounts_row(env: &Env, target: &RoutineTarget, deadline: Instant) -> Row {
    let row = |state, detail: String| Row::new(ROW, state, detail);
    if matches!(target, RoutineTarget::Unread) {
        return row(State::Waiting, "Set up the routine first".into());
    }

    // All swarm reads share half of the time left, so later rows keep theirs.
    let deadline = Instant::now() + deadline.saturating_duration_since(Instant::now()) / 2;
    let providers = match target {
        RoutineTarget::Raw | RoutineTarget::Unread => Vec::new(),
        RoutineTarget::Target(WrapTarget::Agent(agent)) => vec![*agent],
        RoutineTarget::Target(WrapTarget::Profile(profile)) => {
            match resolve_profile(env, profile, deadline) {
                Ok(agents) => agents,
                Err(early) => return early,
            }
        }
    };

    let agents: Vec<_> = ACCOUNT_AGENTS
        .into_iter()
        .filter(|name| providers.iter().any(|agent| agent.name() == *name))
        .collect();
    if agents.is_empty() {
        return row(
            State::Ok,
            "The routine runs no claude or codex agent".into(),
        );
    }

    let lists = read_account_lists(env, &agents, deadline);
    evaluate_accounts(agents, lists)
}

/// Read static profile config once (`swarm roles --json`, no network usage refresh) so signed-out
/// accounts still map to their provider and show the sign-in command.
fn resolve_profile(env: &Env, profile: &str, deadline: Instant) -> Result<Vec<Agent>, Row> {
    let unreadable = || Row::new(ROW, State::Unavailable, "swarm roles could not be read");
    let Some(all) = group::swarm_json(
        &env.swarm,
        &["roles", "--json"],
        deadline,
        MAX_ROLES,
        &|| false,
    ) else {
        return Err(unreadable());
    };

    match runners_in_roles(&all, profile) {
        ProfileRunners::Found(first, rest) => Ok(std::iter::once(first)
            .chain(rest)
            .map(|runner| runner.agent)
            .collect()),
        ProfileRunners::Unsupported => Err(Row::new(
            ROW,
            State::NeedsAction,
            format!("profile {profile}: no runner supported by flow-wrap"),
        )),

        ProfileRunners::Missing => Err(Row::new(
            ROW,
            State::NeedsAction,
            format!("profile {profile}: not defined in swarm roles"),
        )),
        ProfileRunners::Invalid => Err(unreadable()),
    }
}

fn read_account_lists(env: &Env, agents: &[&str], deadline: Instant) -> Vec<Option<Value>> {
    let swarm = &env.swarm;

    thread::scope(|scope| {
        let reads: Vec<_> = agents
            .iter()
            .map(|agent| {
                thread::Builder::new().spawn_scoped(scope, move || {
                    group::swarm_json(
                        swarm,
                        &["accounts", "--provider", agent, "--json"],
                        deadline,
                        MAX_ACCOUNTS,
                        &|| false,
                    )
                })
            })
            .collect();

        reads
            .into_iter()
            .map(|read| read.ok()?.join().ok()?)
            .collect()
    })
}

fn evaluate_accounts(agents: Vec<&'static str>, lists: Vec<Option<Value>>) -> Row {
    let (mut lines, mut missing) = (Vec::new(), Vec::new());
    let mut unread = false;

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
            missing.push(format!(
                "sign one in: swarm accounts login --provider {agent} --name NAME --revision {revision} --json"
            ));
            continue;
        };

        lines.push(format!(
            "{agent}: {signed_in} signed in, swarm picks {auto} first"
        ));
    }

    let state = if unread {
        State::Unavailable
    } else if missing.is_empty() {
        State::Ok
    } else {
        State::NeedsAction
    };
    Row::new(ROW, state, [lines, missing].concat().join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TempDir, executable};
    use serde_json::json;
    use std::{fs, path::Path, time::Duration};

    /// A setup of the accounts row test; see its table.
    type Case = (Env, RoutineTarget, State, String, &'static str);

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
        let agent_target = |agent: Agent| RoutineTarget::Target(WrapTarget::Agent(agent));
        let claude_line = "claude: 2 signed in, swarm picks b first";
        let codex_line = "codex: 0 signed in, no account to start on; sign one in: swarm accounts login --provider codex --name NAME --revision r2 --json";

        // (env, the routine's target, state, detail, the lists read).
        let cases: [Case; 6] = [
            (
                env(&swarm),
                RoutineTarget::Unread,
                State::Waiting,
                "Set up the routine first".into(),
                "",
            ),
            (
                env(&swarm),
                RoutineTarget::Raw,
                State::Ok,
                "The routine runs no claude or codex agent".into(),
                "",
            ),
            (
                env(&swarm),
                agent_target(Agent::Pi),
                State::Ok,
                "The routine runs no claude or codex agent".into(),
                "",
            ),
            (
                env(&swarm),
                agent_target(Agent::Claude),
                State::Ok,
                claude_line.into(),
                "claude\n",
            ),
            (
                env(&swarm),
                agent_target(Agent::Codex),
                State::NeedsAction,
                codex_line.into(),
                "codex\n",
            ),
            (
                env(Path::new("/usr/bin/false")),
                agent_target(Agent::Claude),
                State::Unavailable,
                "claude: the account list could not be read".into(),
                "",
            ),
        ];

        for (env, target, state, detail, read) in cases {
            let _ = fs::remove_file(&calls);
            let deadline = Instant::now() + Duration::from_secs(10);
            let row = accounts_row(&env, &target, deadline);
            assert_eq!((row.state, row.detail), (state, detail), "{target:?}");

            let calls = fs::read_to_string(&calls).unwrap_or_default();
            assert_eq!(calls, read, "{target:?}");
        }
    }
}
