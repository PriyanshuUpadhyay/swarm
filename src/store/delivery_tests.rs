//! Message ring and stall tests.

use super::*;

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;

    #[test]
    fn rings_only_unread_and_rerings_once_until_seen() {
        let mut connection = seed();
        let root = temp_root("old-unread");
        send_message(
            &mut connection,
            &root,
            SESSION,
            ORCHESTRATOR,
            CODER,
            &Kind::Ask,
            "old",
        )
        .unwrap();
        send_message(
            &mut connection,
            &root,
            SESSION,
            ORCHESTRATOR,
            CODER,
            &Kind::Ask,
            "new",
        )
        .unwrap();
        connection
            .execute(
                "UPDATE message SET created_at = unixepoch() - 61 WHERE seq = 0",
                [],
            )
            .unwrap();

        assert!(!has_rung_unread(&connection, SESSION, CODER).unwrap());
        // No ring typed either message, as a held ring leaves them, so they are due at once.
        assert!(rering_due(&connection, SESSION, CODER, 62).unwrap());
        assert!(!rering_due(&connection, OTHER_SESSION, OUTSIDER, 60).unwrap());
        connection
            .execute(
                "UPDATE message SET rung_at = unixepoch(), rings = 1 WHERE seq = 0",
                [],
            )
            .unwrap();
        assert!(has_rung_unread(&connection, SESSION, CODER).unwrap());
        assert!(!rering_due(&connection, SESSION, CODER, 60).unwrap());
        connection
            .execute(
                "UPDATE message SET rung_at = unixepoch() - 61 WHERE seq = 0",
                [],
            )
            .unwrap();
        assert!(rering_due(&connection, SESSION, CODER, 60).unwrap());
        connection
            .execute("UPDATE message SET rings = 2 WHERE seq = 0", [])
            .unwrap();
        assert!(!rering_due(&connection, SESSION, CODER, 60).unwrap());
        inbox(&connection, SESSION, CODER).unwrap();
        assert!(!rering_due(&connection, SESSION, CODER, 60).unwrap());
        ack(&connection, SESSION, 0, CODER).unwrap();
        assert!(!has_rung_unread(&connection, SESSION, CODER).unwrap());
        assert!(!rering_due(&connection, SESSION, CODER, 60).unwrap());
    }

    /// A sweep and a listing can both find a re-ring due before either one rings. The second
    /// update finds the messages rung a moment ago, so it rings nothing and the cap holds.
    #[test]
    fn two_passes_that_find_a_rering_due_ring_it_once() {
        let mut connection = seed();
        let root = temp_root("rering-race");
        let ask = send_message(
            &mut connection,
            &root,
            SESSION,
            ORCHESTRATOR,
            CODER,
            &Kind::Ask,
            "task",
        )
        .unwrap();
        connection
            .execute(
                "UPDATE message SET created_at = unixepoch() - 61, rung_at = unixepoch() - 61,
                                    rings = 1, delivery = 'unconfirmed'",
                [],
            )
            .unwrap();
        assert!(rering_due(&connection, SESSION, CODER, 60).unwrap());
        assert!(rering_due(&connection, SESSION, CODER, 60).unwrap());

        let now = unix_now();
        assert_eq!(
            rering(&connection, SESSION, CODER, 60, now).unwrap(),
            [(ask, 2)]
        );
        assert_eq!(rering(&connection, SESSION, CODER, 60, now).unwrap(), []);
        assert_eq!(
            messages(&connection, SESSION, -1).unwrap()[0].delivery,
            None
        );
    }

    /// A pass that settles a ring stores its result only on that ring, once. A ring that another
    /// pass rang again since, or that has a result already, keeps what it has.
    #[test]
    fn a_ring_result_is_stored_only_on_the_ring_it_settles() {
        let mut connection = seed();
        let root = temp_root("delivery-race");
        let ask = send_message(
            &mut connection,
            &root,
            SESSION,
            ORCHESTRATOR,
            CODER,
            &Kind::Ask,
            "task",
        )
        .unwrap();
        let first_ring = unix_now() - 61;
        connection
            .execute(
                "UPDATE message SET created_at = ?1, rung_at = ?1, rings = 1",
                [first_ring],
            )
            .unwrap();
        let delivery =
            |connection: &Connection| messages(connection, SESSION, -1).unwrap()[0].delivery;

        let second_ring = unix_now();
        rering(&connection, SESSION, CODER, 60, second_ring).unwrap();
        assert!(
            !set_delivery(
                &connection,
                SESSION,
                &[ask],
                first_ring,
                Delivery::Unconfirmed
            )
            .unwrap()
        );
        assert_eq!(delivery(&connection), None);
        assert!(set_delivery(&connection, SESSION, &[ask], second_ring, Delivery::Screen).unwrap());
        assert!(
            !set_delivery(
                &connection,
                SESSION,
                &[ask],
                second_ring,
                Delivery::Unconfirmed
            )
            .unwrap()
        );
        assert_eq!(delivery(&connection), Some(Delivery::Screen));
    }

    /// A ring's result is stored on the messages it rang, and a stall or lost-ring report is
    /// stored once per sender and kind (ADR 0041).
    #[test]
    fn stores_a_ring_result_and_each_report_once() {
        let mut connection = seed();
        let root = temp_root("delivery");
        let send = |connection: &mut Connection, kind: &str| {
            send_message(
                connection,
                &root,
                SESSION,
                CODER,
                ORCHESTRATOR,
                &Kind::parse(kind),
                "body",
            )
        };
        let ask = send(&mut connection, "ask").unwrap();
        let rung_at = unix_now();
        connection
            .execute("UPDATE message SET rung_at = ?1, rings = 1", [rung_at])
            .unwrap();
        assert_eq!(
            messages(&connection, SESSION, -1).unwrap()[0].delivery,
            None
        );

        set_delivery(&connection, SESSION, &[ask], rung_at, Delivery::Hook).unwrap();
        assert_eq!(
            messages(&connection, SESSION, -1).unwrap()[0].delivery,
            Some(Delivery::Hook)
        );
        send(&mut connection, "stall:unacked:0").unwrap();
        assert!(send(&mut connection, "stall:unacked:0").is_err());
        send(&mut connection, "unconfirmed:0").unwrap();
        assert!(send(&mut connection, "unconfirmed:0").is_err());
        send(&mut connection, "note").unwrap();
        send(&mut connection, "note").unwrap();
    }

    /// A child at done with a message it read and did not ack is stalled; so is a child at done
    /// that sent nothing after a ring that started its turn. A reported stall is not found again,
    /// and the chair is never the subject (ADR 0041).
    #[test]
    fn finds_each_stall_once() {
        let mut connection = seed();
        let root = temp_root("stalls");
        let run = |connection: &Connection, sql: &str| connection.execute_batch(sql).unwrap();
        let send = |connection: &mut Connection, from: &str, to: &str, kind: &str| {
            send_message(
                connection,
                &root,
                SESSION,
                from,
                to,
                &Kind::parse(kind),
                "body",
            )
            .unwrap()
        };
        set_pane(&connection, SESSION, CODER, "%2").unwrap();
        set_pane(&connection, SESSION, ORCHESTRATOR, "%1").unwrap();
        let ask = send(&mut connection, ORCHESTRATOR, CODER, "ask");
        run(
            &connection,
            "UPDATE message SET rung_at = unixepoch() - 30, rings = 1, delivery = 'hook'",
        );
        // Working, or done with no read message and a reply sent: no stall.
        set_state(
            &connection,
            SESSION,
            CODER,
            &crate::agent_state::AgentState::Working,
            crate::agent_state::Source::Hook,
            0,
        )
        .unwrap();
        assert!(stalls(&connection, SESSION).unwrap().is_empty());

        // Read, then done without an ack.
        run(&connection, "UPDATE message SET seen_at = unixepoch() - 20");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        set_state(
            &connection,
            SESSION,
            CODER,
            &crate::agent_state::AgentState::DONE,
            crate::agent_state::Source::Hook,
            now,
        )
        .unwrap();
        assert_eq!(
            stalls(&connection, SESSION).unwrap(),
            [Stall {
                agent: CODER.to_owned(),
                what: StallKind::Unacked,
                seq: ask
            }]
        );
        send(
            &mut connection,
            CODER,
            ORCHESTRATOR,
            &format!("stall:unacked:{ask}"),
        );
        assert!(stalls(&connection, SESSION).unwrap().is_empty());

        // Acked, and its own report is no reply: it finished silent.
        ack(&connection, SESSION, ask, CODER).unwrap();
        assert_eq!(
            stalls(&connection, SESSION).unwrap(),
            [Stall {
                agent: CODER.to_owned(),
                what: StallKind::Silent,
                seq: ask
            }]
        );
        send(
            &mut connection,
            CODER,
            ORCHESTRATOR,
            &format!("stall:silent:{ask}"),
        );
        assert!(stalls(&connection, SESSION).unwrap().is_empty());

        // A reply after the ring is no stall; nor is the chair at done with unacked work.
        run(&connection, "DELETE FROM message WHERE kind GLOB 'stall:*'");
        send(&mut connection, CODER, ORCHESTRATOR, "summary");
        run(
            &connection,
            "UPDATE message SET seen_at = unixepoch() - 20 WHERE sender_id = 'coder'",
        );
        set_state(
            &connection,
            SESSION,
            ORCHESTRATOR,
            &crate::agent_state::AgentState::DONE,
            crate::agent_state::Source::Hook,
            now,
        )
        .unwrap();
        assert!(stalls(&connection, SESSION).unwrap().is_empty());
    }

    /// A host record is the agent's own report, as a hook is, so it proves a ring, and its `done`
    /// at the record's time counts for a stall.
    #[test]
    fn a_host_state_proves_a_turn_and_counts_for_a_stall() {
        let mut connection = seed();
        let root = temp_root("host-state");
        set_pane(&connection, SESSION, CODER, "%2").unwrap();
        let ask = send_message(
            &mut connection,
            &root,
            SESSION,
            ORCHESTRATOR,
            CODER,
            &Kind::Ask,
            "body",
        )
        .unwrap();
        connection
            .execute_batch(
                "UPDATE message SET rung_at = 100, rings = 1, delivery = 'hook', seen_at = 101",
            )
            .unwrap();
        set_state(
            &connection,
            SESSION,
            CODER,
            &crate::agent_state::AgentState::Working,
            crate::agent_state::Source::Host,
            100,
        )
        .unwrap();
        assert!(turn_started(&connection, SESSION, CODER, 100).unwrap());
        assert!(!turn_started(&connection, SESSION, CODER, 101).unwrap());
        set_state(
            &connection,
            SESSION,
            CODER,
            &crate::agent_state::AgentState::DONE,
            crate::agent_state::Source::Host,
            105,
        )
        .unwrap();
        assert_eq!(
            stalls(&connection, SESSION).unwrap(),
            [Stall {
                agent: CODER.to_owned(),
                what: StallKind::Unacked,
                seq: ask
            }]
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
