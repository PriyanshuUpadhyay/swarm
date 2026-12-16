//! Test where a complete question starts and which rows identify it.

mod tests {
    use super::super::*;

    #[test]
    fn codex_hooks_review_header_bounds_the_prompt_without_history() {
        let rows = fixture!("codex-hooks-review");
        let hooks = whole_prompt(rows, || None).unwrap();
        assert_eq!(hooks, prompt(rows).unwrap());
        assert_eq!(
            screen_state(Provider::Codex, rows),
            Some(AgentState::waiting(None))
        );

        assert_eq!(
            hooks.question,
            "Hooks need review\n2 hooks are new or changed.\n\
             Hooks can run outside the sandbox after you trust them."
        );

        assert_eq!(
            hooks.choices,
            [
                "Review hooks",
                "Trust all and continue",
                "Continue without trusting (hooks won't run)",
            ]
        );
        assert_eq!((hooks.numbered, hooks.cursor), (true, 0));
        assert_eq!(hooks.keys(1), Some(vec!["2".to_string()]));
    }

    #[test]
    fn every_row_of_a_long_command_is_in_the_question_and_its_id() {
        let command = |first: &str| {
            let rows: String = (1..=6).map(|n| format!("   echo step {n}\n")).collect();
            format!(
                "────\n Bash command\n\n   {first}\n{rows}\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel\n"
            )
        };

        for suffix in ["", "\n   cat <<EOF\n   Hooks need review\n   EOF"] {
            let harmless = prompt(&command(&format!("ls /tmp/work{suffix}"))).unwrap();
            let deleting = prompt(&command(&format!("rm -rf /tmp/work{suffix}"))).unwrap();
            assert!(
                deleting.question.contains("rm -rf /tmp/work"),
                "{}",
                deleting.question
            );
            assert_ne!(deleting.id, harmless.id);
            assert!(!deleting.cut);
        }

        // A question that reaches the top row is read again from the pane's history.
        let screen = command("rm -rf /tmp/work").replace("────\n Bash command\n\n", "");
        assert!(prompt(&screen).unwrap().cut);
        let history = format!("● I will clean up.\n Bash command\n{screen}");
        let whole = whole_prompt(&screen, || Some(history.clone())).unwrap();
        assert!(
            whole.question.starts_with("Bash command\nrm -rf"),
            "{}",
            whole.question
        );
        assert_eq!(whole_prompt(&screen, || None), None);

        // History that lost the question's first rows is refused too, also when it lost the
        // same rows as the screen (a pane that keeps no rows above it).
        let lost = format!("   echo step 0\n{screen}");
        assert_eq!(whole_prompt(&screen, || Some(lost)), None);
        assert_eq!(whole_prompt(&screen, || Some(screen.clone())), None);
        let never = || -> Option<String> { panic!("a whole question needs no history") };
        assert_eq!(whole_prompt(&command("ls"), never), prompt(&command("ls")));
    }

    #[test]
    fn a_blank_row_inside_a_command_at_the_top_row_does_not_end_the_question() {
        let command = |first: &str| {
            format!(
                "────\n Bash command\n\n   {first}\n\n   echo done\n\n Do you want to proceed?\n ❯ 1. Yes\n   2. No\n\n Esc to cancel\n"
            )
        };
        // The pane shows the rows from the blank row below the first command row.
        let screen = |first: &str| {
            let history = command(first);
            let start = history.find("\n\n   echo done").unwrap() + 1;
            history[start..].to_string()
        };
        assert!(prompt(&screen("rm -rf /tmp/work")).unwrap().cut);
        let whole = |first: &str| whole_prompt(&screen(first), || Some(command(first))).unwrap();
        assert!(
            whole("rm -rf /tmp/work")
                .question
                .contains("rm -rf /tmp/work"),
            "{}",
            whole("rm -rf /tmp/work").question
        );
        assert_ne!(whole("rm -rf /tmp/work").id, whole("ls /tmp/work").id);
    }

    #[test]
    fn a_question_that_nothing_closes_above_is_refused_even_when_the_history_is_the_screen() {
        // A Codex folder trust pane is on the alternate screen, so its history is the screen.
        let screen = fixture!("codex-trust");
        assert!(prompt(screen).unwrap().cut);
        assert_eq!(whole_prompt(screen, || Some(screen.to_string())), None);
    }

    #[test]
    fn an_indented_command_row_that_starts_like_history_stays_in_the_question() {
        let command = |first: &str| {
            format!(
                "• Ran ls\n\n  Would you like to run the following command?\n\n  $ {first}\n  > /tmp/result\n  echo done\n\n› 1. Yes, proceed (y)\n  2. No (esc)\n\n  Press enter to confirm or esc to cancel\n"
            )
        };
        let harmless = prompt(&command("printf safe")).unwrap();
        let deleting = prompt(&command("rm -rf /tmp/work")).unwrap();
        assert!(
            deleting
                .question
                .contains("$ rm -rf /tmp/work\n> /tmp/result"),
            "{}",
            deleting.question
        );
        assert_ne!(deleting.id, harmless.id);
        assert!(!deleting.cut);
    }
}
