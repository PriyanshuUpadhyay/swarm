//! Tests for a ring held while the recipient waits on a question (ADR 0160).

use super::*;

mod cases {
    use super::*;
    use crate::cli::test_support::*;

    const QUESTION: &str =
        "  Which branch should I use?\n\n  enter to submit answer · esc to cancel\n";

    fn codex_later_ring(screen: &str, capture: &str) -> (Option<RingResult>, bool) {
        let verbs = "screen = cat '{screen}.visible'\nring = echo ring > '{screen}.rings'";
        let (root, mut conn, session) = ring_session("codex-later", Some("codex"), verbs, capture);
        std::fs::write(root.join("screen.visible"), screen).unwrap();
        let result = Bus::named(&mut conn, &root, "fake", &session)
            .ring_pane(CODER, "%2", Proof::Later)
            .unwrap();
        let typed = root.join("screen.rings").exists();
        std::fs::remove_dir_all(root).unwrap();
        (result, typed)
    }

    fn codex_failed_capture(screen: &str, hooks: &str, proof: Proof) -> (Option<RingResult>, bool) {
        // A third capture before the ring shows hooks to end a capture-only wait promptly.
        let verbs = "capture = echo x >> '{screen}.reads'; [ -f '{screen}.working' ] && \
                     [ \"$(wc -l < '{screen}.reads')\" -gt 2 ] && cat '{screen}'\n\
                     screen = cat '{screen}.visible'\n\
                     ring = mv '{screen}.working' '{screen}.visible'";
        let (root, mut conn, session) = ring_session("codex-wait", Some("codex"), verbs, hooks);
        let working = include_str!("../../../tests/fixtures/screens/codex-working.txt");
        std::fs::write(root.join("screen.visible"), screen).unwrap();
        std::fs::write(root.join("screen.working"), working).unwrap();
        let bus = Bus::named(&mut conn, &root, "fake", &session);
        let result = bus.ring_pane(CODER, "%2", proof).unwrap();
        let typed = !root.join("screen.working").exists();
        std::fs::remove_dir_all(root).unwrap();
        (result, typed)
    }

    fn codex_retry_screens(held: &str) -> [String; 6] {
        let hooks = include_str!("../../../tests/fixtures/screens/codex-hooks-review.txt");
        let (_, tail) = hooks.split_once("› 1. Review hooks\n").unwrap();
        let codex = include_str!("../../../tests/fixtures/screens/codex-queued.txt");
        let (_, footer) = codex.rsplit_once("\n\n").unwrap();
        let wrapped = held.replace(" Run swarm ack", "\n  Run swarm ack");
        [
            held.to_owned(),
            format!("{wrapped}\n\n{footer}"),
            tail.replacen("  2.", "› 2.", 1),
            "  \n".to_owned(),
            QUESTION.to_owned(),
            format!("{held}\n› A different message"),
        ]
    }

    fn codex_retry_steps(proof: Proof) -> [RingStep; 6] {
        let verbs = "screen = cat '{screen}.visible'\nring = true\nkey = true";
        let (root, mut conn, session) = ring_session("codex-retry", Some("codex"), verbs, "");
        let adapter = swarm::adapter::load(&root, "fake").unwrap();
        let bus = Bus::new(&mut conn, &root, &adapter, &session);
        let held = format!("› {}", ring_text(&root));
        std::fs::write(root.join("screen"), &held).unwrap();

        let steps = codex_retry_screens(&held).map(|screen| {
            std::fs::write(root.join("screen.visible"), screen).unwrap();
            bus.settle_one(&adapter, CODER, Some("%2"), Some(Provider::Codex), 0, proof)
                .unwrap()
        });
        std::fs::remove_dir_all(root).unwrap();
        steps
    }

    #[test]
    fn codex_retries_a_ring_only_while_the_visible_input_still_holds_it() {
        for proof in [Proof::Wait, Proof::Later] {
            let [held, wrapped, menu, blank, asking, other] = codex_retry_steps(proof);
            assert!(matches!(held, RingStep::Held), "{proof:?}: held ring");
            assert!(matches!(wrapped, RingStep::Held), "{proof:?}: wrapped ring");
            assert!(matches!(menu, RingStep::Read(None)), "{proof:?}: menu");
            assert!(matches!(blank, RingStep::Read(None)), "{proof:?}: blank");
            assert!(
                matches!(asking, RingStep::Read(None)),
                "{proof:?}: question"
            );
            assert!(matches!(other, RingStep::Read(None)), "{proof:?}: new text");
        }
    }

    #[test]
    fn codex_ring_holds_when_a_question_appears_after_preflight() {
        let idle = include_str!("../../../tests/fixtures/screens/codex-idle.txt");
        let verbs = "screen = cat '{screen}.visible'; cp '{screen}.question' '{screen}.visible'\n\
                     ring = echo ring > '{screen}.rings'; false";
        let (root, mut conn, session) = ring_session("codex-redraw", Some("codex"), verbs, idle);
        std::fs::write(root.join("screen.visible"), idle).unwrap();
        std::fs::write(root.join("screen.question"), QUESTION).unwrap();

        let bus = Bus::named(&mut conn, &root, "fake", &session);
        let result = bus.ring_pane(CODER, "%2", Proof::Wait);
        let typed = root.join("screen.rings").exists();
        std::fs::remove_dir_all(root).unwrap();
        assert!(!typed, "a ring typed into the new question");
        assert_eq!(result.unwrap(), Some(RingResult::Held));
    }

    #[test]
    fn codex_rings_check_for_a_safe_input_before_listing() {
        let hooks = include_str!("../../../tests/fixtures/screens/codex-hooks-review.txt");
        let dialog = format!("$ codex\n{hooks}");
        let held = (Some(RingResult::Held), false);
        assert_eq!(codex_later_ring(&dialog, &dialog), held);
        assert_eq!(codex_later_ring(&dialog, ""), held);
        assert_eq!(codex_later_ring("", &dialog), held);
        assert_eq!(codex_later_ring("", ""), held);

        let trust = include_str!("../../../tests/fixtures/screens/codex-trust.txt");
        assert_eq!(codex_failed_capture(trust, hooks, Proof::Wait), held);
        assert_eq!(codex_failed_capture(trust, hooks, Proof::Later), held);

        let idle = include_str!("../../../tests/fixtures/screens/codex-idle.txt");
        assert_eq!(codex_later_ring(idle, QUESTION), held);
        let history = format!("{dialog}\n{idle}");
        assert_eq!(codex_later_ring(idle, &history), (None, true));
        let delivered = (Some(RingResult::Delivered(Delivery::Screen)), true);
        assert_eq!(codex_failed_capture(idle, hooks, Proof::Wait), delivered);
    }

    /// The owner's question took the ring's Enter as its answer (the chair's review question, 2026-11-24).
    #[test]
    fn a_ring_waits_for_an_open_question_and_goes_once_it_closes() {
        let (root, mut connection, session) = ring_session(
            "held-ring",
            Some("pi"),
            "ring = printf '%s\\n' \"$SWARM_TEXT\" >> '{screen}.rings'",
            include_str!("../../../tests/fixtures/screens/pi-question-select.txt"),
        );
        let rings = root.join("screen.rings");
        let seq = send_task(&root, &mut connection, &session);

        assert!(!rings.exists(), "a ring typed into the open question");
        assert!(swarm::store::ring_held(&connection, &session, CODER).unwrap());
        assert_eq!(delivery_of(&connection, &session, seq), None);

        std::fs::write(
            root.join("screen"),
            include_str!("../../../tests/fixtures/screens/pi-working.txt"),
        )
        .unwrap();
        let adapter = swarm::adapter::load(&root, "fake").unwrap();
        Bus::new(&mut connection, &root, &adapter, &session)
            .rering_if_due(CODER, "%2", Proof::Later)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(&rings).unwrap(),
            format!("{}\n", ring_text(&root))
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
