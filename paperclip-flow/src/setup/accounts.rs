//! The setup row `accounts` (Phase 1b): for each claude or codex agent of the routine, the
//! account that serve's own `swarm accounts` picks first, names only.

use super::{Env, Row, State};
use crate::cli::ACCOUNT_AGENTS;
use serde_json::Value;
use std::{process::Command, thread, time::Instant};

/// For each agent of `kinds`, the routine agent's `--agent` values, that switches accounts: how
/// many accounts are signed in, and the one that swarm's pick (`auto`) names first; a run passes
/// over it when its login cannot be used. `ok` when each has one; with no read of the agent, the
/// row waits for the routine row.
pub(super) fn accounts_row(env: &Env, kinds: Option<&[String]>, deadline: Instant) -> Row {
    let row = |state, detail: String| Row::new("accounts", state, detail);
    let Some(kinds) = kinds else {
        return row(State::Waiting, "Set up the routine first".into());
    };
    let agents: Vec<_> = ACCOUNT_AGENTS
        .into_iter()
        .filter(|agent| kinds.iter().any(|kind| kind == agent))
        .collect();
    if agents.is_empty() {
        return row(
            State::Ok,
            "The routine runs no claude or codex agent".into(),
        );
    }

    // The reads run together and get half of the time left, so the later rows keep theirs.
    let deadline = Instant::now() + deadline.saturating_duration_since(Instant::now()) / 2;
    let lists: Vec<Option<Value>> = thread::scope(|scope| {
        let reads: Vec<_> = agents
            .iter()
            .map(|agent| {
                thread::Builder::new()
                    .spawn_scoped(scope, move || account_list(env, agent, deadline))
            })
            .collect();
        reads
            .into_iter()
            .map(|read| read.ok()?.join().ok()?)
            .collect()
    });

    let mut lines = Vec::new();
    let mut missing = Vec::new();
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
    row(state, [lines, missing].concat().join("; "))
}

/// The value after each `--agent` of flow-wrap's own arguments, which end at `--`.
pub(super) fn agent_kinds<'a>(args: impl Iterator<Item = &'a Value>) -> Vec<String> {
    let args: Vec<_> = args
        .filter_map(Value::as_str)
        .take_while(|arg| *arg != crate::cli::COMMAND_START)
        .collect();
    args.windows(2)
        .filter(|pair| pair[0] == crate::cli::AGENT)
        .map(|pair| pair[1].to_owned())
        .collect()
}

/// `swarm accounts --provider <agent> --json`, or None when it fails.
fn account_list(env: &Env, agent: &str, deadline: Instant) -> Option<Value> {
    let mut list = Command::new(&env.swarm);
    list.args(["accounts", "--provider", agent, "--json"]);
    match crate::group::output_until(&mut list, deadline, 1024 * 1024) {
        Ok((status, text)) if status.success() => serde_json::from_slice(&text).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TempDir, executable};
    use serde_json::json;
    use std::{fs, path::Path, time::Duration};

    #[test]
    fn the_routine_agents_are_the_values_of_flow_wraps_own_agent_flags() {
        let args = json!([
            "--state-dir",
            "/s",
            "--agent",
            "claude",
            "--agent",
            "codex",
            "--",
            "claude",
            "--agent",
            "pi"
        ]);
        let kinds = agent_kinds(args.as_array().unwrap().iter());
        assert_eq!(kinds, ["claude", "codex"]);
    }

    /// A setup of the accounts row test; see its table.
    type Case = (
        Env,
        Option<Vec<String>>,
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
        let kinds = |kinds: &[&str]| kinds.iter().map(|kind| kind.to_string()).collect();
        let claude_line = "claude: 2 signed in, swarm picks b first";
        let codex_line = "codex: 0 signed in, no account to start on; sign one in: swarm accounts login --provider codex --name NAME --revision r2 --json";

        // (env, the routine's --agent values, state, detail, the lists read; None: both, in any
        // order).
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

        for (env, kinds, state, detail, read) in cases {
            let _ = fs::remove_file(&calls);
            let deadline = Instant::now() + Duration::from_secs(10);
            let row = accounts_row(&env, kinds.as_deref(), deadline);
            assert_eq!((row.state, row.detail), (state, detail), "{kinds:?}");

            if let Some(read) = read {
                let calls = fs::read_to_string(&calls).unwrap_or_default();
                assert_eq!(calls, read, "{kinds:?}");
            }
        }
    }
}
