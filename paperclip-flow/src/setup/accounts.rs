//! The setup row `accounts` (Phase 1b): the claude and codex accounts that flow-wrap picks and
//! switches between, read from serve's own `swarm accounts`, names only.

use super::{Env, Row, State};
use serde_json::Value;
use std::{
    process::{Command, Stdio},
    time::Instant,
};

/// The agents whose accounts flow-wrap picks and switches between (Phase 1b).
const ACCOUNT_AGENTS: [&str; 2] = ["claude", "codex"];

/// The claude and codex accounts that `swarm accounts` lists, names only: how many are signed
/// in, and which ones are usable now (signed in, with usage left or unknown). `ok` when each
/// agent of `kinds`, the routine agent's `--agent` values, has a usable one; with no read of the
/// agent, the row waits for the routine row.
pub(super) fn accounts_row(env: &Env, kinds: Option<&[String]>, deadline: Instant) -> Row {
    let mut lines = Vec::new();
    let mut missing = Vec::new();
    let mut unread = false;
    for agent in ACCOUNT_AGENTS {
        let used = kinds.is_some_and(|kinds| kinds.iter().any(|kind| kind == agent));
        let Some(list) = account_list(env, agent, deadline) else {
            unread |= used;
            lines.push(format!("{agent}: the account list could not be read"));
            continue;
        };

        let accounts = list["accounts"].as_array().cloned().unwrap_or_default();
        let signed_in: Vec<_> = accounts
            .iter()
            .filter(|account| account["auth_state"] == "signed_in")
            .collect();
        let usable: Vec<_> = signed_in
            .iter()
            .filter(|account| account["remaining_pct"].as_i64() != Some(0))
            .filter_map(|account| account["name"].as_str())
            .collect();
        let names = if usable.is_empty() {
            String::new()
        } else {
            format!(" ({})", usable.join(", "))
        };
        lines.push(format!(
            "{agent}: {} signed in, {} usable now{names}",
            signed_in.len(),
            usable.len()
        ));
        if used && usable.is_empty() {
            let revision = list["revision"].as_str().unwrap_or("REVISION");
            missing.push(format!(
                "sign one in: swarm accounts login --provider {agent} --name NAME --revision {revision} --json"
            ));
        }
    }

    let detail = lines
        .into_iter()
        .chain(missing.iter().cloned())
        .collect::<Vec<_>>();
    let state = match kinds {
        None => {
            return Row::new(
                "accounts",
                State::Waiting,
                format!("Set up the routine first; {}", detail.join("; ")),
            );
        }
        Some(_) if unread => State::Unavailable,
        Some(_) if !missing.is_empty() => State::NeedsAction,
        Some(_) => State::Ok,
    };
    Row::new("accounts", state, detail.join("; "))
}

/// `swarm accounts --provider <agent> --json`, or None when it fails.
fn account_list(env: &Env, agent: &str, deadline: Instant) -> Option<Value> {
    let output = crate::group::output_until(
        Command::new(&env.swarm)
            .args(["accounts", "--provider", agent, "--json"])
            .stdin(Stdio::null())
            .stderr(Stdio::null()),
        deadline,
        1024 * 1024,
    );
    match output {
        Ok((status, text)) if status.success() => serde_json::from_slice(&text).ok(),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{path::Path, time::Duration};

    #[test]
    fn the_accounts_row_needs_a_usable_account_of_each_agent_in_use() {
        use std::os::unix::fs::PermissionsExt;

        let dir = std::env::temp_dir().join(format!("pcflow-accounts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let swarm = dir.join("swarm");
        let claude = json!({"revision": "r1", "accounts": [
            {"name": "a", "auth_state": "signed_in", "remaining_pct": 40},
            {"name": "b", "auth_state": "signed_in", "remaining_pct": 0},
            {"name": "c", "auth_state": "signed_out", "remaining_pct": null},
        ]});
        let codex = json!({"revision": "r2", "accounts": []});
        let script = format!(
            "#!/bin/sh\ncase \"$*\" in\n\"accounts --provider claude --json\") echo '{claude}' ;;\n\"accounts --provider codex --json\") echo '{codex}' ;;\n*) exit 1 ;;\nesac\n"
        );
        std::fs::write(&swarm, script).unwrap();
        std::fs::set_permissions(&swarm, std::fs::Permissions::from_mode(0o700)).unwrap();

        let env = |swarm: &Path| Env {
            swarm: swarm.into(),
            ..Env::for_state(Path::new("/nonexistent/flow"))
        };
        let kinds = |kinds: &[&str]| {
            kinds
                .iter()
                .map(|kind| kind.to_string())
                .collect::<Vec<_>>()
        };
        let listed = "claude: 2 signed in, 1 usable now (a); codex: 0 signed in, 0 usable now";
        let sign_in =
            "sign one in: swarm accounts login --provider codex --name NAME --revision r2 --json";
        let cases = [
            (env(&swarm), None, State::Waiting, format!("Set up the routine first; {listed}")),
            (env(&swarm), Some(kinds(&[])), State::Ok, listed.to_owned()),
            (env(&swarm), Some(kinds(&["claude"])), State::Ok, listed.to_owned()),
            (
                env(&swarm),
                Some(kinds(&["claude", "codex"])),
                State::NeedsAction,
                format!("{listed}; {sign_in}"),
            ),
            (
                env(Path::new("/usr/bin/false")),
                Some(kinds(&["claude"])),
                State::Unavailable,
                "claude: the account list could not be read; codex: the account list could not be read".to_owned(),
            ),
        ];

        let deadline = Instant::now() + Duration::from_secs(5);
        for (env, kinds, state, detail) in cases {
            let row = accounts_row(&env, kinds.as_deref(), deadline);
            assert_eq!((row.state, row.detail), (state, detail), "{kinds:?}");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }
}
