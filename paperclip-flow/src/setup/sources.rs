//! The setup rows for Slack, Linear and the Cloudflare edge check.

use super::{Checks, Env, LINEAR_SECRET, Row, SLACK_TOKEN, State, write::saved_public_host};
use crate::{keychain, receiver_config};
use serde_json::{Map, Value};
use std::time::Instant;

/// A source of flow-receiver: its row and step name, its Keychain item and its button.
pub(super) struct Source {
    name: &'static str,
    secret: &'static str,
    label: &'static str,
}

pub(super) const SLACK: Source = Source {
    name: "slack",
    secret: SLACK_TOKEN,
    label: "Set up Slack",
};
pub(super) const LINEAR: Source = Source {
    name: "linear",
    secret: LINEAR_SECRET,
    label: "Set up Linear",
};

pub(super) fn source_row(
    source: Source,
    receiver: &Map<String, Value>,
    sources: &Map<String, Value>,
    env: &Env,
    deadline: Instant,
) -> Row {
    let Source {
        name,
        secret,
        label,
    } = source;
    let row = |state, detail: &str| Row::new(name, state, detail).act(name, label);
    if receiver_config::source(receiver, name).is_none() {
        return row(State::NeedsAction, "Not set up");
    }

    match keychain::exists(secret, env.keychain.as_deref(), deadline) {
        Ok(true) => (),
        Ok(false) => {
            return row(
                State::NeedsAction,
                "Saved, but its secret is not in Keychain",
            );
        }
        Err(_) => return row(State::Unavailable, "Keychain could not be read"),
    }

    let source = sources.get(name).cloned().unwrap_or_default();
    let error = source["last_error"].as_str().unwrap_or("no error text");
    let mut row = match source["state"].as_str() {
        Some("listening") if name == "linear" && !source["last_event_unix_secs"].is_u64() => row(
            State::Waiting,
            "Listening; waiting for the first verified event from Linear",
        ),
        Some("listening") => row(State::Ok, "Listening"),
        Some("token_refused") => row(
            State::Down,
            &format!("The source refused the token: {error}"),
        ),
        Some("down") => row(State::Down, &format!("Down: {error}")),
        _ => row(State::Waiting, "Saved; the receiver is not listening yet"),
    };

    row.since_unix_secs = source["since_unix_secs"].as_u64();
    row
}

pub(super) fn edge_row(receiver: &Map<String, Value>, checks: &Checks) -> Row {
    let row = |state, detail: String| Row::new("edge", state, detail);
    if saved_public_host(receiver).is_none() {
        return row(State::Waiting, "Save the Linear public host first".into());
    }

    match checks.edge() {
        None => row(
            State::NeedsAction,
            "Not checked since swarm serve started".into(),
        )
        .act("edge", "Check edge"),
        Some(check) if check.ok => row(State::Ok, check.lines.join("; ")).act("edge", "Check edge"),
        Some(check) if check.no_answer => {
            row(State::Down, check.lines.join("; ")).act("tunnel", "Start tunnel")
        }
        Some(check) => row(State::Down, check.lines.join("; ")).act("edge", "Check edge"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use serde_json::json;
    use std::{path::Path, time::Duration};

    #[test]
    fn a_null_source_is_not_set_up() {
        let Value::Object(receiver) = json!({"slack": null, "linear": null}) else {
            unreachable!()
        };
        let sources = Map::new();

        let env = Env {
            keychain: Some("/nonexistent/test.keychain-db".into()),
            ..Env::for_state(Path::new("/nonexistent/flow"))
        };
        let deadline = Instant::now() + Duration::from_secs(5);

        for source in [SLACK, LINEAR] {
            let row = source_row(source, &receiver, &sources, &env, deadline);
            assert_eq!(
                (row.state, row.detail.as_str()),
                (State::NeedsAction, "Not set up")
            );
        }
    }
}
