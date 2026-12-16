//! The host contract a new agent session reads at start: which host it runs in, whether it is the
//! orchestrator or a worker, and which run-workers runtime line it follows before it spawns anything.
//! Claude, Codex, and AGY run `swarm host-context --provider <p>` as a SessionStart hook.

mod contracts;
use contracts::{APP_CONTEXT, APP_WORKER_CONTEXT};
mod context;
mod status;
mod usage;

pub use context::{
    adapter, contain_worker_history, context, is_agy_pre_invocation, is_worker, render, run_by_pi,
};
pub(crate) use status::base64_text;
pub use status::{StatusScanner, hook_state, program_status};
pub use usage::{
    COUNTED_MESSAGES, ClaudeLogUsage, ClaudeUsage, UsageSnapshot, UsageState, claude_usage,
    codex_usage_snapshot,
};

#[cfg(test)]
#[path = "host/status_tests.rs"]
mod status_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(key, _)| key == name)
                .map(|(_, value)| value.clone())
        }
    }

    #[test]
    fn an_explicit_adapter_overrides_plain_tmux() {
        assert_eq!(adapter(env(&[])), "tmux");
        assert_eq!(
            adapter(env(&[("SWARM_ADAPTER", "tmux-swarm")])),
            "tmux-swarm"
        );
    }

    #[test]
    fn outside_a_host_codex_gets_an_empty_object_and_claude_nothing() {
        assert_eq!(
            render("codex", context("codex", env(&[])).as_deref()),
            "{}\n"
        );
        assert_eq!(render("claude", context("claude", env(&[])).as_deref()), "");

        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&render(
                "agy",
                context("agy", env(&[])).as_deref()
            ))
            .unwrap(),
            serde_json::json!({"injectSteps": []})
        );

        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&render("agy", Some("hello"))).unwrap(),
            serde_json::json!({"injectSteps": [{"systemMessage": {"systemMessage": "hello"}}]})
        );
    }

    /// ADR 0177: a chair asks the owner through Swarm's `ask_user_question` tool, so swarm sees
    /// the wait (ADR 0170); a worker asks its chair instead.
    #[test]
    fn only_the_chair_contracts_ask_through_the_question_tool() {
        let line = "ask with Swarm's `ask_user_question` tool";
        let chair = context("codex", env(&APP_CHAIR)).unwrap();
        assert!(chair.contains(line));
        let mut seat = APP_CHAIR;
        seat[2] = ("SWARM_AGENT_ID", "cl-seat-1");
        let worker = context("codex", env(&seat)).unwrap();
        assert!(!worker.contains(line));
    }

    const APP_CHAIR: [(&str, &str); 4] = [
        ("SWARM_ADAPTER", "tmux-swarm"),
        ("SWARM_SESSION_ID", "01a0eda3-3d95-7f40-a754-77b47626e7ee"),
        ("SWARM_AGENT_ID", "orchestrator"),
        ("TMUX_PANE", "%0"),
    ];

    #[test]
    fn an_app_chair_gets_the_app_contract_with_its_runtime() {
        for provider in ["codex", "claude"] {
            let chair = context(provider, env(&APP_CHAIR)).unwrap();
            assert!(chair.starts_with("[agent-host: swarm-app]\n"), "{provider}");
            assert!(chair.contains("Do not run `swarm session new`"));
            assert!(chair.contains(&format!("\n\n[agent-runtime: {provider}]\n")));
        }
    }

    #[test]
    fn a_child_of_an_app_chair_gets_the_app_worker_contract() {
        let mut seat = APP_CHAIR;
        seat[2] = ("SWARM_AGENT_ID", "cl-seat-1");
        let body = context("codex", env(&seat)).unwrap();
        assert!(body.starts_with("[agent-host: swarm-app — worker]\n"));
    }

    #[test]
    fn the_app_contract_needs_the_solo_adapter_a_session_and_a_tmux_pane() {
        for index in 0..APP_CHAIR.len() {
            if APP_CHAIR[index].0 == "SWARM_AGENT_ID" {
                continue;
            }
            let mut partial = APP_CHAIR;
            partial[index].1 = "";
            assert_eq!(
                context("codex", env(&partial)),
                None,
                "{:?}",
                APP_CHAIR[index]
            );
        }
        let mut plain_tmux = APP_CHAIR;
        plain_tmux[0] = ("SWARM_ADAPTER", "tmux");
        assert_eq!(context("codex", env(&plain_tmux)), None);
    }
}
