//! The host contract a new agent session reads at start: which host it runs in, whether it is the
//! orchestrator or a worker, and which run-workers runtime line it follows before it spawns anything.
//! Claude, Codex, and AGY run `swarm host-context --provider <p>` as a SessionStart hook.

mod contracts;
use contracts::{
    APP_CONTEXT, APP_WORKER_CONTEXT, HERDR_CONTEXT, HERDR_WORKER_CONTEXT, REX_CONTEXT,
    REX_WORKER_CONTEXT, SUPERSET_CONTEXT, SUPERSET_WORKER_CONTEXT,
};
mod context;
mod status;
mod usage;

pub use context::{adapter, contain_worker_history, context, in_rex, is_worker, render, run_by_pi};
pub(crate) use status::base64_text;
pub use status::{
    HookState, StatusScanner, hook_state, host_record, program_status, program_status_report,
};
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

    const HERDR: [(&str, &str); 2] = [("HERDR_ENV", "1"), ("HERDR_PANE_ID", "wK:p1")];

    const SUPERSET: [(&str, &str); 1] = [("SUPERSET_TERMINAL_ID", "t1")];

    /// One precedence order: `SWARM_ADAPTER` > herdr > superset > rex > tmux. An empty host marker (`HERDR_PANE_ID`, `SUPERSET_TERMINAL_ID`, `REX_BLOCK`) counts as unset; `SWARM_ADAPTER` is used as given.
    #[test]
    fn the_adapter_follows_one_precedence_order() {
        let nested_rex = [REX[0], ("TERM_PROGRAM", "tmux"), ("TMUX_PANE", "%0")];
        let cases: [(&[(&str, &str)], &str); 13] = [
            (&[], "tmux"),
            (&HERDR, "herdr"),
            (&[HERDR[0], ("HERDR_PANE_ID", "")], "tmux"),
            (
                &[HERDR[0], HERDR[1], ("SWARM_ADAPTER", "tmux-swarm")],
                "tmux-swarm",
            ),
            (&SUPERSET, "superset"),
            (&[("SUPERSET_TERMINAL_ID", "")], "tmux"),
            (&[HERDR[0], HERDR[1], SUPERSET[0]], "herdr"),
            (&[SUPERSET[0], ("SWARM_ADAPTER", "tmux")], "tmux"),
            (&REX, "rex"),
            (&[("REX_BLOCK", ""), REX[1]], "tmux"),
            (&[HERDR[0], HERDR[1], REX[0], REX[1]], "herdr"),
            (&[SUPERSET[0], REX[0], REX[1]], "superset"),
            (&[REX[0], REX[1], ("SWARM_ADAPTER", "tmux")], "tmux"),
        ];
        for (pairs, expected) in cases {
            assert_eq!(adapter(env(pairs)), expected, "{pairs:?}");
        }
        // A tmux pane inside rex is not a rex block, and has no host contract.
        assert_eq!(adapter(env(&nested_rex)), "tmux");
        assert_eq!(context("claude", env(&nested_rex)), None);
    }

    #[test]
    fn the_superset_contract_marks_chair_and_worker() {
        let chair = context("claude", env(&SUPERSET)).unwrap();
        assert!(chair.starts_with("[agent-host: superset]\n"));
        let worker = context(
            "claude",
            env(&[SUPERSET[0], ("SWARM_AGENT_ID", "cl-seat-1")]),
        );
        assert!(
            worker
                .unwrap()
                .starts_with("[agent-host: superset — worker]")
        );
        let herdr = context("claude", env(&[HERDR[0], HERDR[1], SUPERSET[0]])).unwrap();
        assert!(herdr.starts_with("[agent-host: herdr]\n"));
    }

    const REX: [(&str, &str); 2] = [("REX_BLOCK", "block:1"), ("TERM_PROGRAM", "rex")];

    #[test]
    fn the_rex_contract_marks_chair_and_worker() {
        let chair = context("claude", env(&REX)).unwrap();
        assert!(chair.starts_with("[agent-host: rex]\n"));
        let worker = context(
            "claude",
            env(&[REX[0], REX[1], ("SWARM_AGENT_ID", "cl-seat-1")]),
        );
        assert!(worker.unwrap().starts_with("[agent-host: rex — worker]"));
        let herdr = context("claude", env(&[HERDR[0], HERDR[1], REX[0], REX[1]])).unwrap();
        assert!(herdr.starts_with("[agent-host: herdr]\n"));
        assert_eq!(
            context("claude", env(&[REX[0], REX[1], ("SWARM_ADAPTER", "tmux")])),
            None
        );
        let named = context("claude", env(&[REX[0], REX[1], ("SWARM_ADAPTER", "rex")]));
        assert!(named.unwrap().starts_with("[agent-host: rex]\n"));
    }

    /// A seat learns its own id, role, session, chair, and result rule at start, on every host.
    #[test]
    fn a_worker_contract_names_the_seat_and_where_its_result_goes() {
        let seat = [
            ("SWARM_AGENT_ID", "cl-seat-1"),
            ("SWARM_ROLE", "review.check"),
            ("SWARM_SESSION_ID", "01a15391-109c-75b2-b09c-5eac0d553e25"),
        ];
        for host in [&REX[..], &HERDR[..]] {
            let worker = context("codex", env(&[host, &seat].concat())).unwrap();
            assert!(worker.contains(
                "\n\n[swarm-seat]\nYou are seat `cl-seat-1` with role `review.check` in swarm session `01a15391-109c-75b2-b09c-5eac0d553e25`. Your chair is `orchestrator`.\nSend your final result to the chair with `swarm finish`, and a question with `swarm send orchestrator <kind>`, as the swarm-voice skill says."
            ), "{worker}");
            assert!(
                !worker.contains("[agent-runtime"),
                "a leaf starts no workers: {worker}"
            );
        }
        let no_role = context("claude", env(&[REX[0], REX[1], seat[0], seat[2]])).unwrap();
        assert!(
            no_role.contains("You are seat `cl-seat-1` in swarm session"),
            "{no_role}"
        );
        let chair = context(
            "claude",
            env(&[
                REX[0],
                REX[1],
                ("SWARM_AGENT_ID", "orchestrator"),
                seat[1],
                seat[2],
            ]),
        )
        .unwrap();
        assert!(!chair.contains("[swarm-seat]"));
        let empty = context(
            "claude",
            env(&[REX[0], REX[1], ("SWARM_AGENT_ID", ""), seat[2]]),
        );
        assert!(!empty.unwrap().contains("[swarm-seat]"));
        let herdr_child = context(
            "claude",
            env(&[HERDR[0], HERDR[1], ("HERDR_AGENT_PANE", "1")]),
        );
        assert!(!herdr_child.unwrap().contains("[swarm-seat]"));
    }

    #[test]
    fn outside_a_host_codex_gets_an_empty_object_and_claude_nothing() {
        assert_eq!(
            render("codex", context("codex", env(&[])).as_deref()),
            "{}\n"
        );
        assert_eq!(render("claude", context("claude", env(&[])).as_deref()), "");
        assert_eq!(render("agy", None), "{\"injectSteps\":[]}\n");
    }

    #[test]
    fn codex_and_claude_orchestrators_get_the_same_host_contract() {
        let codex = context("codex", env(&HERDR)).unwrap();
        let claude = context("claude", env(&HERDR)).unwrap();
        assert!(codex.find("[agent-host: herdr]") < codex.find("[agent-runtime: codex]"));
        assert_eq!(
            codex.split("\n\n[agent-runtime").next(),
            claude.split("\n\n[agent-runtime").next()
        );
        assert!(!codex.contains("herdr status"));
    }

    #[test]
    fn a_worker_marker_gives_the_worker_contract_but_the_orchestrator_seat_does_not() {
        for marker in [("HERDR_AGENT_PANE", "1"), ("SWARM_AGENT_ID", "cl-seat-1")] {
            let body = context("codex", env(&[HERDR[0], HERDR[1], marker])).unwrap();
            assert!(body.contains("[agent-host: herdr — worker]"), "{marker:?}");
        }
        let seat = context(
            "claude",
            env(&[HERDR[0], HERDR[1], ("SWARM_AGENT_ID", "orchestrator")]),
        )
        .unwrap();
        assert!(seat.starts_with("[agent-host: herdr]\n"));
    }

    /// ADR 0044: a hand chair notifies the owner when its run is done; a worker never does. ADR
    /// 0138: swarm notifies at the app chair's turn end, so that chair does not.
    #[test]
    fn only_the_chair_contracts_name_swarm_notify() {
        let line = "- When the run is done, notify the owner with `swarm notify";
        for chair in [HERDR_CONTEXT, SUPERSET_CONTEXT, REX_CONTEXT] {
            assert!(chair.contains(line), "{chair}");
        }
        assert!(APP_CONTEXT.contains("do not run `swarm notify`"));
        for worker in [
            HERDR_WORKER_CONTEXT,
            SUPERSET_WORKER_CONTEXT,
            REX_WORKER_CONTEXT,
            APP_WORKER_CONTEXT,
        ] {
            assert!(!worker.contains("swarm notify"), "{worker}");
        }
    }

    /// ADR 0177: a chair asks the owner through the CLI's question tool, so swarm sees the wait
    /// (ADR 0170); a worker asks its chair instead.
    #[test]
    fn only_the_chair_contracts_ask_through_the_question_tool() {
        let line = "ask with the CLI's question tool";
        for chair in [HERDR_CONTEXT, SUPERSET_CONTEXT, REX_CONTEXT, APP_CONTEXT] {
            assert!(chair.contains(line), "{chair}");
        }
        for worker in [
            HERDR_WORKER_CONTEXT,
            SUPERSET_WORKER_CONTEXT,
            REX_WORKER_CONTEXT,
            APP_WORKER_CONTEXT,
        ] {
            assert!(!worker.contains(line), "{worker}");
        }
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

    #[test]
    fn an_explicit_swarm_adapter_wins_over_the_superset_contract() {
        assert_eq!(
            context("claude", env(&[SUPERSET[0], ("SWARM_ADAPTER", "tmux")])),
            None
        );
        let app: Vec<_> = APP_CHAIR.iter().chain(SUPERSET.iter()).copied().collect();
        let body = context("claude", env(&app)).unwrap();
        assert!(body.starts_with("[agent-host: swarm-app]\n"));
        let named = context("claude", env(&[SUPERSET[0], ("SWARM_ADAPTER", "superset")]));
        assert!(named.unwrap().starts_with("[agent-host: superset]\n"));
    }

    #[test]
    fn herdr_wins_when_an_app_chair_env_is_also_present() {
        let both: Vec<_> = HERDR.iter().chain(APP_CHAIR.iter()).copied().collect();
        let body = context("claude", env(&both)).unwrap();
        assert!(body.starts_with("[agent-host: herdr]\n"));
    }
}
