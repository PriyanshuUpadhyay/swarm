//! The setup row `accounts` (Phase 1b): for each claude or codex agent of the routine (direct
//! `--agent` or `--profile` resolved from `swarm roles --json`), the account that serve's own
//! `swarm accounts` picks first, names only.

use super::{Env, Row, State, routine::RoutineTargets};
use crate::{
    cli::ACCOUNT_AGENTS,
    profile::{MAX_ROLES, ProfileLookup, lookup_in_roles, swarm_json},
};
use serde_json::Value;
use std::{thread, time::Instant};

const MAX_ACCOUNTS: u64 = 1024 * 1024;

/// For each agent of `targets`, the routine agent's `--agent` and `--profile` values, that
/// switches accounts: how many accounts are signed in, and the one that swarm's pick (`auto`)
/// names first; a run passes over it when its login cannot be used. `ok` when each has one; with
/// no read of the agent, the row waits for the routine row.
pub(super) fn accounts_row(env: &Env, targets: Option<&RoutineTargets>, deadline: Instant) -> Row {
    let row = |state, detail: String| Row::new("accounts", state, detail);
    let Some(targets) = targets else {
        return row(State::Waiting, "Set up the routine first".into());
    };

    // All swarm reads share half of the time left, so later rows keep theirs.
    let deadline = Instant::now() + deadline.saturating_duration_since(Instant::now()) / 2;
    let mut kinds = targets.agents.clone();
    let mut lines = Vec::new();
    let mut missing = Vec::new();
    let mut unread = false;

    if !targets.profiles.is_empty() {
        resolve_profiles(
            env,
            &targets.profiles,
            deadline,
            &mut kinds,
            &mut lines,
            &mut missing,
            &mut unread,
        );
    }

    let agents: Vec<_> = ACCOUNT_AGENTS
        .into_iter()
        .filter(|agent| kinds.iter().any(|kind| kind == agent))
        .collect();
    if agents.is_empty() && !unread && missing.is_empty() {
        return row(
            State::Ok,
            "The routine runs no claude or codex agent".into(),
        );
    }

    let lists = read_account_lists(env, &agents, deadline);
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
    row(state, [lines, missing].concat().join("; "))
}

/// Read static profile config once (`swarm roles --json`, no network usage refresh) so signed-out
/// accounts still map to their provider and show the sign-in command.
fn resolve_profiles(
    env: &Env,
    profiles: &[String],
    deadline: Instant,
    kinds: &mut Vec<String>,
    lines: &mut Vec<String>,
    missing: &mut Vec<String>,
    unread: &mut bool,
) {
    let all = swarm_json(
        &env.swarm,
        &["roles", "--json"],
        deadline,
        MAX_ROLES,
        &|| false,
    );

    let Some(all) = all else {
        *unread = true;
        lines.push("swarm roles could not be read".into());
        return;
    };

    for profile in profiles {
        match lookup_in_roles(&all, profile) {
            ProfileLookup::Found(runner) => kinds.push(runner.kind.name().to_owned()),
            ProfileLookup::Unsupported => missing.push(format!(
                "profile {profile}: no runner supported by flow-wrap"
            )),
            ProfileLookup::Missing => {
                missing.push(format!("profile {profile}: not defined in swarm roles"))
            }
        }
    }
}

fn read_account_lists(env: &Env, agents: &[&str], deadline: Instant) -> Vec<Option<Value>> {
    let swarm = &env.swarm;

    thread::scope(|scope| {
        let reads: Vec<_> = agents
            .iter()
            .map(|agent| {
                thread::Builder::new().spawn_scoped(scope, move || {
                    swarm_json(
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TempDir, executable};
    use serde_json::json;
    use std::{fs, path::Path, time::Duration};

    /// A setup of the accounts row test; see its table.
    type Case = (
        Env,
        Option<RoutineTargets>,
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
        let kinds = |kinds: &[&str]| RoutineTargets {
            agents: kinds.iter().map(|kind| kind.to_string()).collect(),
            profiles: Vec::new(),
        };
        let claude_line = "claude: 2 signed in, swarm picks b first";
        let codex_line = "codex: 0 signed in, no account to start on; sign one in: swarm accounts login --provider codex --name NAME --revision r2 --json";

        // (env, the routine's targets, state, detail, the lists read; None: both, in any order).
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
                Some(kinds(&["pi"])),
                State::Ok,
                "The routine runs no claude or codex agent".into(),
                Some(""),
            ),
            (
                env(&swarm),
                Some(kinds(&["claude"])),
                State::Ok,
                claude_line.into(),
                Some("claude\n"),
            ),
            (
                env(&swarm),
                Some(kinds(&["codex"])),
                State::NeedsAction,
                codex_line.into(),
                Some("codex\n"),
            ),
            (
                env(&swarm),
                Some(kinds(&["codex", "claude"])),
                State::NeedsAction,
                format!("{claude_line}; {codex_line}"),
                None,
            ),
            (
                env(Path::new("/usr/bin/false")),
                Some(kinds(&["claude"])),
                State::Unavailable,
                "claude: the account list could not be read".into(),
                Some(""),
            ),
        ];

        for (env, targets, state, detail, read) in cases {
            let _ = fs::remove_file(&calls);
            let deadline = Instant::now() + Duration::from_secs(10);
            let row = accounts_row(&env, targets.as_ref(), deadline);
            assert_eq!((row.state, row.detail), (state, detail), "{targets:?}");

            if let Some(read) = read {
                let calls = fs::read_to_string(&calls).unwrap_or_default();
                assert_eq!(calls, read, "{targets:?}");
            }
        }
    }
}
