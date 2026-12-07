//! Tests for CLI ring.

use super::*;

mod cases {
    use super::*;
    use crate::cli::test_support::*;

    #[test]
    fn claude_rering_presses_enter_after_the_session_deadline() {
        patient_rings();
        let root = std::env::temp_dir().join(format!("swarm-claude-ring-{}", uuid::Uuid::now_v7()));
        let mut connection = swarm::store::open(std::path::Path::new(":memory:")).unwrap();
        let session = swarm::store::create_session(&connection, "lane", &root, None, None).unwrap();
        swarm::store::add_agent(&connection, &session, ORCHESTRATOR, "chair").unwrap();
        swarm::store::add_agent(&connection, &session, CODER, "code").unwrap();
        swarm::store::set_provider(&connection, &session, CODER, "claude").unwrap();
        swarm::store::send_message(
            &mut connection,
            &root,
            &session,
            ORCHESTRATOR,
            CODER,
            "ask",
            "one",
        )
        .unwrap();
        connection
            .execute("UPDATE message SET created_at = unixepoch() - 61", [])
            .unwrap();
        let screen = root.join("screen");
        let log = root.join("log");
        std::fs::write(&screen, "────\n❯ \n────\n").unwrap();
        // The ring stays typed in the composer until Enter starts a turn, which proves the ring.
        let mut adapter = swarm::adapter::parse(
            "fake",
            &format!(
                "self = true\nspawn = true\nlist = true\nclose = true\n\
                 capture = cat \"$SWARM_PANE\"\n\
                 ring = echo ring >> '{log}'; printf '────\\n❯ %s\\n────\\n' \"$SWARM_TEXT\" > \"$SWARM_PANE\"\n\
                 key = echo \"$SWARM_KEY\" >> '{log}'; printf '✻ Thinking…\\n────\\n❯ \\n────\\n' > \"$SWARM_PANE\"\n",
                log = log.display()
            ),
        )
        .unwrap();
        adapter.deadline = Some(std::time::Instant::now());
        rering_if_due(
            &mut connection,
            &root,
            &adapter,
            &session,
            CODER,
            screen.to_str().unwrap(),
            Proof::Wait,
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "ring\nEnter\n");
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A fake Claude pane that draws its input box on the third read, keeps a ring unsent in the
    /// box as a starting Claude does, and starts a turn on Enter.
    #[test]
    fn a_ring_to_claude_waits_for_the_input_box_and_presses_enter_until_it_sends() {
        patient_rings();
        let (dir, connection, session) =
            ring_session("ring-pane", Some("claude"), "", "$ claude\n");
        let box_rows = |text: &str| format!("────\n❯ {text}\n────\n");
        std::fs::write(dir.join("empty"), box_rows("")).unwrap();
        std::fs::write(
            dir.join("working"),
            format!("✻ Thinking…\n{}", box_rows("")),
        )
        .unwrap();
        let d = dir.display();
        let adapter = swarm::adapter::parse(
            "fake",
            &format!(
                "self = true\nspawn = true\nlist = true\nclose = true\n\
                 capture = n=$(($(cat '{d}/reads' 2>/dev/null || echo 0) + 1)); echo $n > '{d}/reads'; \
                 [ $n = 3 ] && cp '{d}/empty' '{d}/screen'; echo read >> '{d}/log'; cat '{d}/screen'\n\
                 ring = echo ring >> '{d}/log'; printf '────\\n❯ %s\\n────\\n' \"$SWARM_TEXT\" > '{d}/screen'\n\
                 key = echo \"$SWARM_KEY\" >> '{d}/log'; cp '{d}/working' '{d}/screen'\n"
            ),
        )
        .unwrap();
        let delivery = ring_pane(
            &connection,
            &adapter,
            &dir,
            &session,
            CODER,
            "%2",
            Proof::Wait,
        )
        .unwrap();
        assert_eq!(delivery, Some(Delivery::Screen));
        assert_eq!(
            std::fs::read_to_string(dir.join("log")).unwrap(),
            "read\nread\nread\nring\nread\nEnter\nread\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn deliver_rings_only_when_no_unread_is_rung() {
        patient_rings();
        let root = std::env::temp_dir().join(format!("swarm-deliver-test-{}", std::process::id()));
        let adapters = root.join("adapters");
        let ring_log = root.join("rings");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&adapters).unwrap();
        std::fs::write(
            adapters.join("fake.conf"),
            format!(
                "self = true\nspawn = true\nring = printf '%s\\n' \"$SWARM_PANE:$SWARM_TEXT\" >> '{}'\nlist = true\nclose = true\ncapture = true\n",
                ring_log.display()
            ),
        )
        .unwrap();
        let mut connection = swarm::store::open(std::path::Path::new(":memory:")).unwrap();
        let session = swarm::store::create_session(
            &connection,
            "lane",
            std::path::Path::new("/test"),
            None,
            None,
        )
        .unwrap();
        swarm::store::add_agent(&connection, &session, ORCHESTRATOR, "orchestrator").unwrap();
        swarm::store::add_agent(&connection, &session, CODER, "coder").unwrap();
        swarm::store::set_pane(&connection, &session, CODER, "%2").unwrap();

        let first = deliver(
            &mut connection,
            &root,
            "fake",
            &session,
            ORCHESTRATOR,
            CODER,
            "ask",
            "first",
        )
        .unwrap();
        let second = deliver(
            &mut connection,
            &root,
            "fake",
            &session,
            ORCHESTRATOR,
            CODER,
            "ask",
            "second",
        )
        .unwrap();
        assert_eq!((first, second), (0, 1));
        let ring = format!("%2:{}\n", ring_text(&root));
        assert_eq!(std::fs::read_to_string(&ring_log).unwrap(), ring);

        ack(&mut connection, &root, "fake", &session, CODER, first).unwrap();
        assert_eq!(std::fs::read_to_string(&ring_log).unwrap(), ring.repeat(2));
        ack(&mut connection, &root, "fake", &session, CODER, second).unwrap();
        assert_eq!(std::fs::read_to_string(&ring_log).unwrap(), ring.repeat(2));
        deliver(
            &mut connection,
            &root,
            "fake",
            &session,
            ORCHESTRATOR,
            CODER,
            "ask",
            "third",
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&ring_log).unwrap(), ring.repeat(3));

        // The coder listed "third" but has not acked it, so "fourth" is news and must ring.
        swarm::store::inbox(&connection, &session, CODER).unwrap();
        deliver(
            &mut connection,
            &root,
            "fake",
            &session,
            ORCHESTRATOR,
            CODER,
            "ask",
            "fourth",
        )
        .unwrap();
        assert_eq!(std::fs::read_to_string(&ring_log).unwrap(), ring.repeat(4));
    }

    /// A working screen after the ring proves it. A pane with no provider and no Herdr status
    /// cannot prove a ring, so it is stored as unchecked with no wait.
    #[test]
    fn a_working_screen_proves_a_ring_and_a_pane_with_no_reader_is_unchecked() {
        patient_rings();
        let (root, mut connection, session) = ring_session(
            "screen-proof",
            Some("agy"),
            "ring = cp \"{screen}.working\" \"{screen}\"",
            include_str!("../../../tests/fixtures/screens/agy-idle.txt"),
        );
        std::fs::write(
            root.join("screen.working"),
            include_str!("../../../tests/fixtures/screens/agy-working.txt"),
        )
        .unwrap();
        let seq = send_task(&root, &mut connection, &session);
        assert_eq!(
            delivery_of(&connection, &session, seq).as_deref(),
            Some("screen")
        );
        std::fs::remove_dir_all(root).unwrap();

        let (root, mut connection, session) =
            ring_session("unchecked", None, "ring = true", "anything\n");
        let seq = send_task(&root, &mut connection, &session);
        assert_eq!(
            delivery_of(&connection, &session, seq).as_deref(),
            Some("unchecked")
        );
        std::fs::remove_dir_all(root).unwrap();
    }

    /// A pass whose batch deadline is spent cannot read the pane. That is no evidence, so a late
    /// ring with no proof in the store stays for a pass with time to read its screen.
    #[test]
    fn a_pass_out_of_time_leaves_a_late_ring_unsettled() {
        let (root, mut connection, session) = ring_session(
            "settle-no-time",
            Some("agy"),
            "ring = true",
            include_str!("../../../tests/fixtures/screens/agy-working.txt"),
        );
        let ask = swarm::store::send_message(
            &mut connection,
            &root,
            &session,
            ORCHESTRATOR,
            CODER,
            "ask",
            "task",
        )
        .unwrap();
        connection
            .execute(
                "UPDATE message SET rung_at = unixepoch() - ?1, rings = 1",
                [RING_TIMEOUT.as_secs() + 1],
            )
            .unwrap();
        let adapter = swarm::adapter::Adapter {
            deadline: Some(std::time::Instant::now()),
            ..swarm::adapter::load(&root, "fake").unwrap()
        };
        settle_rings(
            &mut connection,
            &root,
            &adapter,
            &session,
            Proof::Later,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(delivery_of(&connection, &session, ask), None);

        // A pass with time reads the working screen that a busy CLI shows (ADR 0038).
        let adapter = swarm::adapter::load(&root, "fake").unwrap();
        settle_rings(
            &mut connection,
            &root,
            &adapter,
            &session,
            Proof::Later,
            &mut Vec::new(),
        )
        .unwrap();
        assert_eq!(
            delivery_of(&connection, &session, ask).as_deref(),
            Some("screen")
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
