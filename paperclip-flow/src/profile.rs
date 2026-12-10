//! Shared Swarm profile runner lookup and translation for `flow-wrap --profile` and the
//! `accounts` setup row.

use crate::cli::Agent;
use serde_json::Value;

const CLAUDE_BRIDGE: &str = "claude-bridge/";
pub const MAX_ROLES: u64 = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedRunner {
    pub agent: Agent,
    pub model: String,
    pub effort: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProfileRunners {
    /// At least one supported runner in profile order (`first`, followed by any `rest`).
    Found(ResolvedRunner, Vec<ResolvedRunner>),
    Unsupported,
    Missing,
    Invalid,
}

/// Map a Swarm runner JSON object (`provider`, `model`, `effort`) into a runner that flow-wrap
/// can box. `pi` with `claude-bridge/<model>` translates to native `claude` so Claude profiles
/// keep their top model and multi-account switching inside the box.
pub fn parse_runner(runner: &Value) -> Option<ResolvedRunner> {
    let provider = runner["provider"].as_str()?;
    let model = runner["model"].as_str().unwrap_or_default();
    let effort = runner["effort"].as_str().unwrap_or_default().to_owned();

    let (agent, model) = match Agent::parse(provider)? {
        agent @ (Agent::Claude | Agent::Codex) => (agent, model.to_owned()),
        Agent::Pi => match model.strip_prefix(CLAUDE_BRIDGE) {
            Some(claude_model) if !claude_model.is_empty() => {
                (Agent::Claude, claude_model.to_owned())
            }
            Some(_) => return None,
            // `pi` needs a `provider/model` ID, which also rejects `""` and `"default"`.
            None if model.contains('/') => (Agent::Pi, model.to_owned()),
            None => return None,
        },
    };

    Some(ResolvedRunner {
        agent,
        model,
        effort,
    })
}

/// Find `profile` in `swarm roles --json` output and collect every runner supported by flow-wrap
/// in profile order. Returns `Invalid` when the JSON shape lacks a `profiles` or `runners` array.
pub fn runners_in_roles(all: &Value, profile: &str) -> ProfileRunners {
    let Some(profiles) = all["profiles"].as_array() else {
        return ProfileRunners::Invalid;
    };

    let Some(entry) = profiles
        .iter()
        .find(|entry| entry["name"].as_str() == Some(profile))
    else {
        return ProfileRunners::Missing;
    };

    let Some(runners) = entry["runners"].as_array() else {
        return ProfileRunners::Invalid;
    };

    let mut supported = runners.iter().filter_map(parse_runner);
    match supported.next() {
        Some(first) => ProfileRunners::Found(first, supported.collect()),
        None => ProfileRunners::Unsupported,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_runner_rejects_unsupported_providers_and_bare_pi_models() {
        // Model contains `/` so only the provider gate (`Agent::parse`) can reject `agy`.
        assert_eq!(
            parse_runner(&json!({"provider": "agy", "model": "google/gemini-4"})),
            None
        );
        assert_eq!(
            parse_runner(&json!({"provider": "pi", "model": "default"})),
            None
        );
        assert_eq!(
            parse_runner(&json!({"provider": "pi", "model": "claude-bridge/"})),
            None
        );

        assert_eq!(
            parse_runner(&json!({"provider": "pi", "model": "openrouter/model"})),
            Some(ResolvedRunner {
                agent: Agent::Pi,
                model: "openrouter/model".into(),
                effort: String::new(),
            })
        );
    }

    #[test]
    fn runners_in_roles_distinguishes_found_unsupported_missing_and_invalid() {
        assert_eq!(
            runners_in_roles(&json!({}), "build"),
            ProfileRunners::Invalid
        );
        assert_eq!(
            runners_in_roles(&json!({"profiles": [{"name": "build"}]}), "build"),
            ProfileRunners::Invalid
        );

        let all = json!({"profiles": [
            {"name": "agy-only", "runners": [{"provider": "agy", "model": "x"}]},
            {"name": "both", "runners": [
                {"provider": "agy", "model": "x"},
                {"provider": "pi", "model": "claude-bridge/claude-opus-5-5"},
                {"provider": "codex", "model": "gpt-6.2-sol"},
            ]},
        ]});

        assert_eq!(runners_in_roles(&all, "missing"), ProfileRunners::Missing);
        assert_eq!(
            runners_in_roles(&all, "agy-only"),
            ProfileRunners::Unsupported
        );

        assert_eq!(
            runners_in_roles(&all, "both"),
            ProfileRunners::Found(
                ResolvedRunner {
                    agent: Agent::Claude,
                    model: "claude-opus-5-5".into(),
                    effort: String::new(),
                },
                vec![ResolvedRunner {
                    agent: Agent::Codex,
                    model: "gpt-6.2-sol".into(),
                    effort: String::new(),
                }],
            )
        );
    }
}
