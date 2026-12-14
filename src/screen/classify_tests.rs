//! Test provider screen classification and pane reads.

mod tests {
    use super::super::*;

    #[test]
    fn classifies_every_fixture() {
        use AgentState::{Idle, Working};
        const BLOCKED: AgentState = AgentState::Waiting {
            kind: None,
            detail: None,
        };
        let cases = [
            (Provider::Claude, fixture!("claude-idle"), Some(Idle)),
            (Provider::Claude, fixture!("claude-done"), Some(Idle)),
            (Provider::Claude, fixture!("claude-after-esc"), Some(Idle)),
            (Provider::Claude, fixture!("claude-waiting"), Some(BLOCKED)),
            (
                Provider::Claude,
                fixture!("claude-submit-answers"),
                Some(BLOCKED),
            ),
            (Provider::Claude, fixture!("claude-working"), Some(Working)),
            (Provider::Claude, "  Esc to interrupt", Some(Working)),
            (Provider::Codex, fixture!("codex-idle"), Some(Idle)),
            (Provider::Codex, fixture!("codex-waiting"), Some(BLOCKED)),
            (
                Provider::Codex,
                fixture!("codex-hooks-review"),
                Some(BLOCKED),
            ),
            (Provider::Codex, fixture!("codex-working"), Some(Working)),
            (Provider::Agy, fixture!("agy-idle"), Some(Idle)),
            (Provider::Agy, fixture!("agy-waiting"), Some(BLOCKED)),
            (Provider::Agy, fixture!("agy-working"), Some(Working)),
            (Provider::Agy, "────\n> \n────\n", Some(Idle)),
            (Provider::Agy, "Unknown dialog without composer\n", None),
            (Provider::Agy, "$ agy --model gemini\n", None),
            (Provider::Pi, fixture!("pi-idle"), Some(Idle)),
            (Provider::Pi, fixture!("pi-trust"), Some(BLOCKED)),
            (Provider::Pi, fixture!("pi-ring-unsent"), Some(Idle)),
            (Provider::Pi, fixture!("pi-working"), Some(Working)),
            (Provider::Pi, "$ pi --model x\n", None),
            (Provider::Claude, "", None),
            (Provider::Claude, "$ ls\nsrc\n", None),
        ];
        for (provider, rows, expected) in cases {
            assert_eq!(
                screen_state(provider, rows),
                expected,
                "{provider}:\n{rows}"
            );
        }
    }

    #[test]
    fn an_answer_with_no_end_row_under_its_echo_is_working() {
        // Claude hides its spinner row while it writes the answer.
        let writing = "❯ Write about the windmill.\n\n⏺ The first windmills ground grain.\n\n────\n❯ \n────\n";
        assert_eq!(
            screen_state(Provider::Claude, writing),
            Some(AgentState::Working)
        );
        let ended = writing.replace("\n\n────", "\n✻ Sautéed for 9s · done 1:34 AM\n────");
        assert_eq!(
            screen_state(Provider::Claude, &ended),
            Some(AgentState::Idle)
        );
        let quoted = ended.replace(
            "Write about the windmill.",
            "What does Esc to interrupt mean?",
        );
        assert_eq!(
            screen_state(Provider::Claude, &quoted),
            Some(AgentState::Idle)
        );

        // Codex hides its working row while it writes the answer.
        let writing = fixture!("codex-turn-text");
        assert_eq!(
            screen_state(Provider::Codex, writing),
            Some(AgentState::Working)
        );
        let ended = writing.replace("\n› Ask Codex", "  Worked for 12s • 6:52 PM\n› Ask Codex");
        assert_eq!(
            screen_state(Provider::Codex, &ended),
            Some(AgentState::Idle)
        );
    }

    #[test]
    fn a_codex_error_row_above_the_idle_composer_is_a_failure_with_its_message() {
        let rows = fixture!("codex-failed");
        assert_eq!(
            screen_state(Provider::Codex, rows),
            Some(AgentState::Failed(None))
        );
        assert_eq!(
            failure_detail(Provider::Codex, rows).as_deref(),
            Some("stream disconnected before completion: rate limit reached for gpt-5.5-codex")
        );
        // Output after the error means a later turn went on.
        let recovered = rows.replace("\n\n› Ask", "\n\n• Retried and passed.\n\n› Ask");
        assert_eq!(
            screen_state(Provider::Codex, &recovered),
            Some(AgentState::Idle)
        );
        assert_eq!(
            failure_detail(Provider::Codex, fixture!("codex-idle")),
            None
        );
        assert_eq!(
            failure_detail(Provider::Codex, "› prompt\n■ error after the composer\n"),
            None
        );
        let stopped =
            "■ Conversation interrupted - tell the model what to do differently.\n\n› Ask\n";
        assert_eq!(
            screen_state(Provider::Codex, stopped),
            Some(AgentState::Idle)
        );
        assert_eq!(failure_detail(Provider::Codex, stopped), None);
        assert_eq!(
            resolve(
                Some(Provider::Codex),
                Some(&AgentState::DONE),
                Some(970),
                Some(Source::Hook),
                Some(&AgentState::Failed(None)),
                1_000
            ),
            (
                Some(AgentState::Failed(None)),
                Some(&AgentState::Failed(None))
            )
        );
    }

    #[test]
    fn a_numbered_draft_on_the_input_line_is_the_idle_prompt() {
        // Build the draft from the fixture's own input line, which has U+00A0 after the ❯.
        let fixture = fixture!("claude-idle");
        let input = fixture.lines().find(|line| line.starts_with('❯')).unwrap();
        let claude = fixture.replace(input, "❯\u{a0}1. rerun the tests");
        assert_ne!(claude, fixture);
        assert_eq!(
            screen_state(Provider::Claude, &claude),
            Some(AgentState::Idle)
        );
        let asked = format!("● Do you want to add a test?\n\n{claude}");
        assert_eq!(
            screen_state(Provider::Claude, &asked),
            Some(AgentState::Idle)
        );
        let codex =
            fixture!("codex-idle").replace("› Ask Codex to do anything", "› 1. rerun the tests");
        assert_ne!(codex, fixture!("codex-idle"));
        assert_eq!(
            screen_state(Provider::Codex, &codex),
            Some(AgentState::Idle)
        );
        let asked = format!("• Would you like to run the suite next?\n{codex}");
        assert_eq!(
            screen_state(Provider::Codex, &asked),
            Some(AgentState::Idle)
        );
        let list = "• Would you like to:\n  1. Fix the flaky test\n  2. Rerun the suite\n\n› 1. Fix the flaky test\n\n  ? for shortcuts                                100% context left\n";
        assert_eq!(screen_state(Provider::Codex, list), Some(AgentState::Idle));
        // Real approvals still wait.
        assert_eq!(
            screen_state(Provider::Claude, fixture!("claude-waiting")),
            Some(AgentState::waiting(None))
        );
        assert_eq!(
            screen_state(Provider::Codex, fixture!("codex-waiting")),
            Some(AgentState::waiting(None))
        );
    }

    #[test]
    fn a_question_in_an_answer_above_the_idle_prompt_is_not_an_approval() {
        let answer = "● Done. Do you want to add a test for it?\n\n";
        let rows = format!("{answer}{}", fixture!("claude-idle"));
        assert_eq!(
            screen_state(Provider::Claude, &rows),
            Some(AgentState::Idle)
        );
        let codex = format!(
            "• Would you like to run the suite next?\n{}",
            fixture!("codex-idle")
        );
        assert_eq!(
            screen_state(Provider::Codex, &codex),
            Some(AgentState::Idle)
        );
        // Codex's request for input keeps its footer on one row, with no choice rows.
        let asking = "  Which branch should I use?\n\n  enter to submit answer · esc to cancel\n";
        assert_eq!(
            screen_state(Provider::Codex, asking),
            Some(AgentState::waiting(None))
        );
    }

    #[test]
    fn reads_only_the_bottom_rows() {
        let old_prompt = format!("{}{}", fixture!("claude-waiting"), "text\n".repeat(ROWS));
        assert_eq!(screen_state(Provider::Claude, &old_prompt), None);
    }
}
