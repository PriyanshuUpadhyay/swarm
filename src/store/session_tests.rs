//! Session row tests.

use super::*;

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;

    /// The chair id and log the store holds for `session`.
    fn chair_and_log(connection: &Connection, session: &str) -> (Option<String>, Option<String>) {
        connection
            .query_row(
                "SELECT chair_id, chair_log FROM session WHERE id = ?1",
                [session],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .unwrap()
    }

    #[test]
    fn reads_a_sessions_cwd_and_archive_time() {
        let mut connection = open(Path::new(":memory:")).unwrap();
        let session =
            create_session(&connection, TalkMode::Lane, Path::new("/w"), None, None).unwrap();
        assert_eq!(
            session_cwd_and_archived_at(&connection, &session).unwrap(),
            Some(("/w".into(), None))
        );

        set_sessions_archived(&mut connection, std::slice::from_ref(&session), true).unwrap();
        let (_, archived_at) = session_cwd_and_archived_at(&connection, &session)
            .unwrap()
            .unwrap();
        assert!(archived_at.is_some());

        assert_eq!(
            session_cwd_and_archived_at(&connection, "no-such").unwrap(),
            None
        );
    }

    #[test]
    fn creates_sessions_with_unique_uuid_v7_ids() {
        let connection = seed();
        let relay = create_session(
            &connection,
            TalkMode::Relay,
            Path::new("/relay"),
            None,
            None,
        )
        .unwrap();
        let open_id =
            create_session(&connection, TalkMode::Open, Path::new("/open"), None, None).unwrap();
        assert_eq!(uuid::Uuid::parse_str(&relay).unwrap().get_version_num(), 7);
        assert_ne!(relay, open_id);

        let count: i64 = connection
            .query_row("SELECT count(*) FROM session", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 4);
    }

    #[test]
    fn an_agy_chair_log_names_its_conversation() {
        let connection = open(Path::new(":memory:")).unwrap();
        let session =
            create_session(&connection, TalkMode::Lane, Path::new("/w"), None, None).unwrap();
        set_chair_provider(&connection, &session, crate::providers::Provider::Agy).unwrap();

        let log = |id: &str| {
            // A folder above the home may be named `brain` too; the conversation folder is the last one.
            format!(
                "/brain/.gemini/antigravity-cli/brain/{id}/.system_generated/logs/transcript_full.jsonl"
            )
        };
        let chair = |connection: &Connection| chair_and_log(connection, &session);

        let id = "90f7dfab-e45b-43ed-87d0-1b6497513ac7";
        set_chair_log(&connection, &session, Path::new(&log(id))).unwrap();
        assert_eq!(chair(&connection), (Some(id.into()), Some(log(id))));

        // `/clear` in the chair's pane starts a new conversation, which the chat follows. A nested
        // `agy -p` never gets here (hooks.rs nested_run).
        let next = "01a15e73-0000-7000-8000-000000000001";
        set_chair_log(&connection, &session, Path::new(&log(next))).unwrap();
        assert_eq!(chair(&connection), (Some(next.into()), Some(log(next))));
    }

    #[test]
    fn a_chair_named_again_keeps_its_log_and_a_new_one_drops_it() {
        let connection = open(Path::new(":memory:")).unwrap();
        let session = create_session(
            &connection,
            TalkMode::Lane,
            Path::new("/w"),
            Some(("claude", "a")),
            None,
        )
        .unwrap();
        let log = |connection: &Connection| chair_and_log(connection, &session).1;

        set_chair_log(&connection, &session, Path::new("/logs/a.jsonl")).unwrap();
        set_chair(&connection, &session, Some(("claude", "a"))).unwrap();
        assert_eq!(
            log(&connection).as_deref(),
            Some("/logs/a.jsonl"),
            "a resume keeps the log"
        );

        set_chair(&connection, &session, Some(("claude", "b"))).unwrap();
        assert_eq!(log(&connection), None, "/clear starts a new log");
    }

    #[test]
    fn a_found_chair_log_is_stored_only_while_its_chair_has_no_log() {
        let connection = open(Path::new(":memory:")).unwrap();
        let (a, b, c) = (
            "90f7dfab-e45b-43ed-87d0-1b6497513ac7",
            "01a15e73-0000-7000-8000-000000000001",
            "01a15e73-0000-7000-8000-000000000002",
        );
        let session = create_session(
            &connection,
            TalkMode::Lane,
            Path::new("/w"),
            Some(("agy", a)),
            None,
        )
        .unwrap();

        let log = |id: &str| {
            format!("/h/.gemini/antigravity-cli/brain/{id}/.system_generated/logs/transcript.jsonl")
        };
        let chair = || chair_and_log(&connection, &session);

        store_found_chair_log(&connection, &session, ("agy", a), Path::new(&log(a))).unwrap();
        assert_eq!(chair(), (Some(a.into()), Some(log(a))));

        // A log the row holds stays, even when a search for the same chair finds another path.
        store_found_chair_log(&connection, &session, ("agy", a), Path::new("/other.jsonl"))
            .unwrap();
        assert_eq!(chair(), (Some(a.into()), Some(log(a))));

        // A snapshot that read the row before a `/clear` hook stored the new log must not undo it.
        set_chair_log(&connection, &session, Path::new(&log(b))).unwrap();
        store_found_chair_log(&connection, &session, ("agy", a), Path::new(&log(a))).unwrap();
        assert_eq!(chair(), (Some(b.into()), Some(log(b))));

        // Nor may it give a newly named chair the old chair's log.
        set_chair(&connection, &session, Some(("agy", c))).unwrap();
        store_found_chair_log(&connection, &session, ("agy", b), Path::new(&log(b))).unwrap();
        assert_eq!(chair(), (Some(c.into()), None));

        // Nor a log found for the same id under another provider.
        store_found_chair_log(&connection, &session, ("claude", c), Path::new(&log(c))).unwrap();
        assert_eq!(chair(), (Some(c.into()), None));
    }
}
