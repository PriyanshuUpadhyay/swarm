//! Tests for typing the owner's text, and for emptying pi's input box.

use super::*;

mod cases {
    use super::*;
    use crate::cli::test_support::*;

    #[test]
    fn flow_chair_requires_a_successful_lookup_before_relaunch() {
        let session = uuid::Uuid::now_v7().to_string();
        let shipped = swarm::adapter::shipped("tmux-swarm").unwrap();
        let mut adapter = swarm::adapter::parse("tmux-swarm", shipped).unwrap();
        adapter.deadline = Some(std::time::Instant::now() + std::time::Duration::from_secs(1));
        // No tmux on PATH, and the PTY client fails. Neither host can confirm absence.
        adapter.list = format!("PATH=/dev/null; SWARM_EXE=false; {}", adapter.list);
        assert_eq!(adapter.run("list", &[]).unwrap(), "");
        for pane in [format!("pty:{session}:1"), "%1".to_owned()] {
            assert!(
                flow_chair(&adapter, &session, &pane, Provider::Pi).is_err(),
                "{pane}"
            );
        }

        // A stopped tmux server, unlike a missing executable, confirms the pane is gone.
        adapter.list = format!(
            "tmux() {{ echo 'no server running on /tmp/test' >&2; return 1; }}; {}",
            adapter.list
        );
        assert!(matches!(
            flow_chair(&adapter, &session, "%1", Provider::Pi),
            Ok(FlowChair::Missing)
        ));
    }

    #[test]
    fn flow_followup_refuses_a_codex_question_below_an_old_echo() {
        let shipped = swarm::adapter::shipped("tmux-swarm").unwrap();
        let mut adapter = swarm::adapter::parse("tmux-swarm", shipped).unwrap();
        adapter.list = "echo '%2 codex session=swarm_test_orchestrator'".into();
        let mut chair = |rows: &str| {
            adapter.screen = Some(format!("echo '{rows}'"));
            flow_chair(&adapter, "test", "%2", Provider::Codex).unwrap()
        };

        assert!(matches!(chair("› "), FlowChair::Ready { .. }));
        let question = "› previous turn\n\n  Which branch should I use?\n\n  enter to submit answer · esc to cancel";
        assert!(matches!(chair(question), FlowChair::Unverified));
    }

    #[test]
    fn typed_text_does_not_answer_a_codex_question() {
        let (dir, connection, session) = ring_session(
            "type-question",
            Some("codex"),
            "ring = echo typed > '{screen}.typed'",
            include_str!("../../../tests/fixtures/screens/codex-waiting.txt"),
        );
        let mut adapter = swarm::adapter::load(&dir, "fake").unwrap();
        let result = type_text(&connection, &adapter, &dir, &session, CODER, "%2", "hi");
        assert!(!dir.join("screen.typed").exists());
        assert!(result.is_err());

        // The approval can appear between the idle capture and the newer visible screen.
        adapter.screen = Some(adapter.capture.clone());
        std::fs::write(
            dir.join("idle"),
            include_str!("../../../tests/fixtures/screens/codex-idle.txt"),
        )
        .unwrap();
        adapter.capture = format!("cat '{}'", dir.join("idle").display());
        let result = type_text(&connection, &adapter, &dir, &session, CODER, "%2", "hi");
        let typed = dir.join("screen.typed").exists();
        std::fs::remove_dir_all(dir).unwrap();
        assert!(!typed);
        assert!(result.is_err());
    }

    #[test]
    fn typed_text_still_held_when_enter_is_refused_is_not_a_success() {
        let (dir, connection, session) = ring_session(
            "type-held",
            Some("codex"),
            "capture = cat '{screen}'; if [ ! -e '{screen}.sent' ]; then echo '› ' > '{screen}'; fi\n\
             screen = if [ -e '{screen}.sent' ]; then cat '{screen}.question'; else cat '{screen}'; fi\n\
             ring = echo ring >> '{screen}.sent'; echo \"› $SWARM_TEXT\" > '{screen}'\n\
             key = echo \"$SWARM_KEY\" >> '{screen}.sent'",
            "$ codex\n",
        );
        let question = include_str!("../../../tests/fixtures/screens/codex-waiting.txt");
        std::fs::write(dir.join("screen.question"), format!("────\n{question}")).unwrap();
        let adapter = swarm::adapter::load(&dir, "fake").unwrap();
        let result = type_text(&connection, &adapter, &dir, &session, CODER, "%2", "hi");
        let sent = std::fs::read_to_string(dir.join("screen.sent")).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(sent, "ring\n");
        assert!(result.is_err(), "the held text was not submitted");
    }

    /// A fake pi pane that draws its input box on the third read, keeps the text unsent in the
    /// box as a starting pi does, and starts a turn on Enter.
    #[test]
    fn typed_text_waits_for_the_input_box_and_presses_enter_until_it_sends() {
        let (dir, connection, session) = ring_session("type-pane", Some("pi"), "", "$ pi\n");
        let box_rows = |text: &str| format!("────\n{text}\n────\n~/project\n");
        std::fs::write(dir.join("empty"), box_rows("")).unwrap();
        std::fs::write(
            dir.join("working"),
            "hi\n── ⠏ Working ──\n\n────\n~/project\n",
        )
        .unwrap();
        let d = dir.display();
        let adapter = swarm::adapter::parse(
            "fake",
            &format!(
                "self = true\nspawn = true\nlist = true\nclose = true\n\
                 capture = n=$(($(cat '{d}/reads' 2>/dev/null || echo 0) + 1)); echo $n > '{d}/reads'; \
                 [ $n = 3 ] && cp '{d}/empty' '{d}/screen'; echo read >> '{d}/log'; cat '{d}/screen'\n\
                 ring = echo ring >> '{d}/log'; printf '────\\n%s\\n────\\n~/project\\n' \"$SWARM_TEXT\" > '{d}/screen'\n\
                 key = echo \"$SWARM_KEY\" >> '{d}/log'; cp '{d}/working' '{d}/screen'\n"
            ),
        )
        .unwrap();
        type_text(&connection, &adapter, &dir, &session, CODER, "%2", "hi").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("log")).unwrap(),
            "read\nread\nread\nread\nring\nread\nEnter\nread\n"
        );
        // A pi that drew its box before the send takes the text and its Enter, so no read follows.
        std::fs::remove_file(dir.join("log")).unwrap();
        std::fs::copy(dir.join("empty"), dir.join("screen")).unwrap();
        type_text(&connection, &adapter, &dir, &session, CODER, "%2", "hi").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("log")).unwrap(),
            "read\nread\nring\n"
        );
        // pi puts queued text back in its box on a stop, and a send would join it.
        std::fs::remove_file(dir.join("log")).unwrap();
        std::fs::write(dir.join("screen"), box_rows("steer four")).unwrap();
        let refused =
            type_text(&connection, &adapter, &dir, &session, CODER, "%2", "hi").unwrap_err();
        assert!(
            refused.to_string().contains("input box holds text"),
            "{refused}"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("log")).unwrap(),
            "read\nread\n"
        );
        // A ring that pi kept unsent is swarm's own text, so Enter sends it and the text follows.
        std::fs::remove_file(dir.join("log")).unwrap();
        std::fs::write(dir.join("screen"), box_rows(&ring_text(&dir))).unwrap();
        type_text(&connection, &adapter, &dir, &session, CODER, "%2", "hi").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("log")).unwrap(),
            "read\nread\nEnter\nread\nring\n"
        );
        // pi's folder trust screen is a question, so typed text and its Enter would pick a choice.
        std::fs::remove_file(dir.join("log")).unwrap();
        std::fs::write(
            dir.join("screen"),
            include_str!("../../../tests/fixtures/screens/pi-trust.txt"),
        )
        .unwrap();
        let refused =
            type_text(&connection, &adapter, &dir, &session, CODER, "%2", "hi").unwrap_err();
        assert!(
            refused.to_string().contains("shows a question"),
            "{refused}"
        );
        assert!(
            !std::fs::read_to_string(dir.join("log"))
                .unwrap()
                .contains("ring")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Codex draws its box after the first screen read. After dispatch, the visible
    // screen may disagree with the capture or be the only available reading.
    fn delayed_codex_send(
        visible: &str,
        configure: impl FnOnce(&mut swarm::adapter::Adapter),
    ) -> (CliResult, String) {
        let verbs = "screen = if [ -f '{screen}.log' ]; then cat '{screen}.visible'; \
                     else cat '{screen}'; echo '›' > '{screen}'; fi\n\
                     ring = echo ring >> '{screen}.log'; echo \"› $SWARM_TEXT\" > '{screen}'\n\
                     key = echo \"$SWARM_KEY\" >> '{screen}.log'; echo '›' > '{screen}'";
        let (dir, conn, session) = ring_session("type-codex", Some("codex"), verbs, "$ codex\n");
        std::fs::write(dir.join("screen.visible"), visible).unwrap();
        let mut adapter = swarm::adapter::load(&dir, "fake").unwrap();
        adapter.deadline = Some(std::time::Instant::now() + PANE_READ_TIMEOUT);
        configure(&mut adapter);

        let result = type_text(&conn, &adapter, &dir, &session, CODER, "%2", "hi");
        let log = std::fs::read_to_string(dir.join("screen.log")).unwrap();
        std::fs::remove_dir_all(dir).unwrap();
        (result, log)
    }

    #[test]
    fn delayed_codex_send_reports_uncertainty_instead_of_answering_a_hook_review() {
        let hooks = include_str!("../../../tests/fixtures/screens/codex-hooks-review.txt");
        let (sent, log) = delayed_codex_send("› hi\n", |_| {});
        sent.unwrap();
        assert_eq!(log, "ring\nEnter\n");
        let (result, log) = delayed_codex_send(hooks, |_| {});
        assert_eq!(log, "ring\n");
        assert!(result.unwrap_err().to_string().contains("send unconfirmed"));
    }

    #[test]
    fn clipped_codex_capture_does_not_confirm_a_send() {
        let hooks = include_str!("../../../tests/fixtures/screens/codex-hooks-review.txt");
        let (result, log) = delayed_codex_send(hooks, |adapter| {
            adapter.ring = adapter
                .ring
                .replace("› $SWARM_TEXT", "  › $SWARM_TEXT\n\n  ? for shortcuts");
        });
        assert_eq!(log, "ring\n");
        assert!(result.unwrap_err().is::<crate::SendUnconfirmed>());
    }

    #[test]
    fn delayed_codex_send_is_unconfirmed_when_capture_fails_or_is_blank() {
        for capture in ["exit 1", "echo ' '"] {
            let (result, log) = delayed_codex_send("› hi\n", |a| a.capture = capture.into());
            assert_eq!(log, "ring\n");
            assert!(result.unwrap_err().is::<crate::SendUnconfirmed>());
        }
    }

    #[test]
    fn delayed_codex_send_is_unconfirmed_when_enter_reports_an_error() {
        let (result, log) = delayed_codex_send("› hi\n", |adapter| {
            adapter.key.as_mut().unwrap().push_str("; exit 1");
        });
        assert_eq!(log, "ring\nEnter\n");
        assert!(result.unwrap_err().is::<crate::SendUnconfirmed>());
    }

    /// A starting AGY pane draws its `─` / `>` / `─` box after startup, holds the first prompt
    /// unsent until Enter, and clears the box once submitted.
    #[test]
    fn typed_text_to_starting_agy_waits_for_the_input_box_and_retries_enter() {
        let (dir, connection, session) =
            ring_session("type-agy", Some("agy"), "", "$ agy --model gemini\n");
        let box_rows =
            |text: &str| format!("────\n> {text}\n────\n? for shortcuts   accept-edits · Gemini\n");
        std::fs::write(dir.join("empty"), box_rows("")).unwrap();
        std::fs::write(
            dir.join("working"),
            "────\n> hi\n\n⣯  Generating...\n────\n> \n────\nesc to cancel\n",
        )
        .unwrap();
        let d = dir.display();
        let adapter = swarm::adapter::parse(
            "fake",
            &format!(
                "self = true\nspawn = true\nlist = true\nclose = true\n\
                 capture = n=$(($(cat '{d}/reads' 2>/dev/null || echo 0) + 1)); echo $n > '{d}/reads'; \
                 [ $n = 2 ] && cp '{d}/empty' '{d}/screen'; echo read >> '{d}/log'; cat '{d}/screen'\n\
                 ring = echo ring >> '{d}/log'; printf '────\\n> %s\\n────\\n? for shortcuts\\n' \"$SWARM_TEXT\" > '{d}/screen'\n\
                 key = echo \"$SWARM_KEY\" >> '{d}/log'; cp '{d}/working' '{d}/screen'\n"
            ),
        )
        .unwrap();
        type_text(&connection, &adapter, &dir, &session, CODER, "%2", "hi").unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("log")).unwrap(),
            "read\nread\nring\nread\nEnter\nread\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fake pi box of lines: M-Up puts the queue in it, and BSpace takes the last line, as the
    /// C-e, C-u, BSpace round does in pi.
    #[test]
    fn clear_box_takes_the_queue_back_and_empties_the_box() {
        let dir = std::env::temp_dir().join(format!("swarm-clear-box-{}", uuid::Uuid::now_v7()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.display();
        std::fs::write(dir.join("queue"), "steer one\nsteer two\n").unwrap();
        std::fs::write(dir.join("lines"), "").unwrap();
        let adapter = swarm::adapter::parse(
            "fake",
            &format!(
                "self = true\nspawn = true\nlist = true\nclose = true\nring = true\n\
                 capture = [ -e '{d}/broken' ] && exit 0; printf '────\\n'; cat '{d}/lines'; printf '────\\n~/project\\n'\n\
                 key = echo \"$SWARM_KEY\" >> '{d}/log'; case \"$SWARM_KEY\" in M-Up) cp '{d}/queue' '{d}/lines' ;; BSpace) sed -i.bak '$d' '{d}/lines' ;; esac\n"
            ),
        )
        .unwrap();
        assert_eq!(
            clear_box(&adapter, "%2", true).unwrap(),
            "cleared\nsteer one steer two"
        );
        assert_eq!(
            std::fs::read_to_string(dir.join("log")).unwrap(),
            "M-Up\nC-e\nC-u\nBSpace\nC-e\nC-u\nBSpace\n"
        );
        // Nothing queued: the box stays empty, and no other key is pressed.
        std::fs::remove_file(dir.join("log")).unwrap();
        std::fs::write(dir.join("queue"), "").unwrap();
        assert_eq!(clear_box(&adapter, "%2", true).unwrap(), "empty");
        assert_eq!(std::fs::read_to_string(dir.join("log")).unwrap(), "M-Up\n");
        // A box swarm cannot read is never cleared blind.
        std::fs::remove_file(dir.join("log")).unwrap();
        std::fs::write(dir.join("lines"), "kept\n").unwrap();
        std::fs::write(dir.join("broken"), "").unwrap();
        assert!(clear_box(&adapter, "%2", false).is_err());
        assert!(!dir.join("log").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
