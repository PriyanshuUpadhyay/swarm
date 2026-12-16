//! Test provider input boxes and unsent text.

mod tests {
    use super::super::*;

    #[test]
    fn claude_input_box_holds_only_an_unsent_ring() {
        let ring = "swarm: new message. Run swarm inbox and read each body at \
                    /Users/x/.swarm/<body_path>. Run swarm ack <seq> only after you finish that message.";
        let unsent = fixture!("claude-ring-unsent");
        assert!(holds(Provider::Claude, unsent, ring));
        // The box wraps a long ring onto a second row.
        let wrapped = unsent.replace(" Run swarm ack <seq>", " Run swarm ack\n  <seq>");
        assert!(holds(Provider::Claude, &wrapped, ring));
        // A sent ring stays in the history above an empty box, which shows only its hint.
        assert_eq!(
            claude_composer(fixture!("claude-idle")).as_deref(),
            Some("Try \"fix typecheck errors\"")
        );
        assert!(!holds(
            Provider::Claude,
            &format!("❯ {ring}\n{}", fixture!("claude-idle")),
            ring
        ));
        // A starting CLI has no box yet, and a question is never a held ring.
        assert_eq!(claude_composer("$ claude --model haiku\n"), None);
        assert!(!holds(Provider::Claude, fixture!("claude-waiting"), ring));
    }

    #[test]
    fn codex_input_box_holds_a_digit_but_not_a_clipped_hook_choice() {
        let (_, tail) = fixture!("codex-hooks-review")
            .split_once("› 1. Review hooks\n")
            .unwrap();
        let menu = tail.replacen("  2.", "› 2.", 1);
        let input = format!("{menu}\n› 2");
        assert!(holds(Provider::Codex, &input, "2"));
        assert!(codex_input_ready(&input));
        assert!(!holds(Provider::Codex, &menu, "2"));
        assert!(!codex_input_ready(&menu));
    }

    #[test]
    fn codex_draft_keeps_an_indented_marker_as_input_text() {
        let wrapped = "› owner text\n  › hi\n\n  ? for shortcuts";
        assert!(!codex_holds_draft(wrapped, "hi"));
        assert!(holds(Provider::Codex, wrapped, "owner text › hi"));
        assert!(codex_holds_draft(wrapped, "owner text › hi"));
        assert!(!codex_holds_draft("  › hi\n\n  ? for shortcuts", "hi"));

        let current = "› owner text\n\n› hi\n\n  ? for shortcuts";
        assert!(codex_holds_draft(current, "hi"));
        assert!(!codex_holds_draft(current, "owner text"));
        assert!(!holds(Provider::Codex, current, "owner text"));
    }

    #[test]
    fn pi_input_box_holds_only_an_unsent_ring() {
        let ring = "Reply with only the word ok.";
        assert!(reads_composer(Provider::Pi));
        assert!(holds(Provider::Pi, fixture!("pi-ring-unsent"), ring));
        // The box is empty while idle and once the ring is sent, even though the sent text stays
        // in the history above the box.
        assert_eq!(
            composer(Provider::Pi, fixture!("pi-idle")).as_deref(),
            Some("")
        );
        assert_eq!(
            composer(Provider::Pi, fixture!("pi-working")).as_deref(),
            Some("")
        );
        assert!(!holds(Provider::Pi, fixture!("pi-working"), ring));
        // pi's folder trust screen sits between the box's rules, but it is a question, not text.
        assert_eq!(composer(Provider::Pi, fixture!("pi-trust")), None);
        // A starting pi has no box yet.
        assert_eq!(composer(Provider::Pi, "$ pi --model x\n"), None);
    }

    #[test]
    fn agy_input_box_holds_only_an_unsent_prompt() {
        let prompt_text = "Fix the sidebar title and prompt submission for AGY.";
        assert!(reads_composer(Provider::Agy));
        let box_rows = |body: &str| {
            format!(
                "────────────────────────────────────────────────────────────────────────────────\n\
                 > {body}\n\
                 ────────────────────────────────────────────────────────────────────────────────\n\
                 ? for shortcuts                                 accept-edits · Gemini 4 · high\n"
            )
        };
        assert!(holds(Provider::Agy, &box_rows(prompt_text), prompt_text));
        // The box wraps a long prompt onto a second row.
        let wrapped = box_rows("Fix the sidebar title and\n  prompt submission for AGY.");
        assert!(holds(Provider::Agy, &wrapped, prompt_text));
        // A sent prompt stays in history above an empty box while a turn runs.
        assert_eq!(
            composer(Provider::Agy, fixture!("agy-turn-spinner")).as_deref(),
            Some("")
        );
        assert!(!holds(
            Provider::Agy,
            fixture!("agy-turn-spinner"),
            "Run the shell command"
        ));
        // When a background task runs, AGY draws a `• [HH:MM:SS] ...` tray between the box's
        // bottom rule and one more rule right above `? for shortcuts`.
        let with_task_tray = "\
────────────────────────────────────────────────────────────────────────────────
>
────────────────────────────────────────────────────────────────────────────────
• [18:17:06] /Users/you/proj/scripts/dev.sh check test running
────────────────────────────────────────────────────────────────────────────────
? for shortcuts                  accept-edits · Gemini 4 Neon · high · 1 task(s) · /tasks
";
        assert_eq!(composer(Provider::Agy, with_task_tray).as_deref(), Some(""));
        assert!(!waits_on_owner(
            Some(Provider::Agy),
            Some(&AgentState::DONE),
            with_task_tray
        ));
        // A starting AGY pane, a question, a trust screen, or a picker below an old rule has no box.
        assert_eq!(composer(Provider::Agy, "$ agy --model gemini\n"), None);
        assert_eq!(composer(Provider::Agy, fixture!("agy-trust")), None);
        assert_eq!(composer(Provider::Agy, fixture!("agy-question")), None);
        assert_eq!(composer(Provider::Agy, fixture!("agy-waiting")), None);
        let picker = "────\n> old prompt\n────\nSelect model\n1. A\n2. B\n3. C\n4. D\n";
        assert_eq!(composer(Provider::Agy, picker), None);
    }

    #[test]
    fn pi_queue_lists_the_queued_lines_above_its_box() {
        let queued = |mode: &str, text: &str| QueuedMessage {
            mode: mode.into(),
            text: text.into(),
        };
        // pi cuts a long line to the pane's width.
        assert_eq!(
            pi_queue(fixture!("pi-queued")),
            Some(vec![
                queued("steering", "first queued note"),
                queued(
                    "steering",
                    "second queued note that is quite long so that it will need to be cut by the truncated..."
                ),
            ])
        );
        let follow_up = fixture!("pi-queued")
            .replace(" ↳ Option+Up", " Follow-up: after the turn\n ↳ Option+Up");
        assert_eq!(
            pi_queue(&follow_up).unwrap()[2],
            queued("follow-up", "after the turn")
        );
        // A queued line that the history quotes is not in the queue.
        let quoted = format!(" Steering: a quoted line\n{}", fixture!("pi-queued"));
        assert_eq!(pi_queue(&quoted).unwrap().len(), 2);
        // pi stacks a status or an extension widget between the hint and its box; the queue still
        // shows.
        let widget = fixture!("pi-queued").replace(
            " ↳ Option+Up to edit all queued messages\n",
            " ↳ Option+Up to edit all queued messages\n Auto-compacting... (esc to cancel)\n",
        );
        assert_eq!(pi_queue(&widget).unwrap().len(), 2);
        // With no hint line nothing is queued.
        assert_eq!(pi_queue(fixture!("pi-idle")), Some(vec![]));
        assert_eq!(pi_queue(&quoted.replace("↳ ", "")), Some(vec![]));
        // A starting pi has no box, so its queue is not read.
        assert_eq!(pi_queue("$ pi --model x\n"), None);
    }
}
