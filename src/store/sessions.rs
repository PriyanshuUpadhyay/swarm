//! Session records and chair settings.

use super::*;

pub fn create_session(
    connection: &Connection,
    talk_mode: TalkMode,
    cwd: &Path,
    chair: Option<(&str, &str)>,
    adapter: Option<&str>,
) -> Result<String, Box<dyn std::error::Error>> {
    let id = uuid::Uuid::now_v7().to_string();
    let cwd = cwd.to_string_lossy().into_owned();
    let (chair_provider, chair_id) = chair.unzip();
    connection.execute(
        "INSERT INTO session (id, talk_mode, cwd, adapter, chair_provider, chair_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        (
            &id,
            talk_mode.as_str(),
            cwd,
            adapter,
            chair_provider,
            chair_id,
        ),
    )?;
    Ok(id)
}

pub const CHAT_CONTINUED_MESSAGE: &str =
    "This chat continued in a newer session. Open the newer chat.";

const LIVE_CONTINUATION: &str =
    "SELECT 1 FROM session WHERE continuation_of = :source AND archived_at IS NULL";

pub fn continuation_source_state(
    connection: &Connection,
    id: &str,
) -> rusqlite::Result<(bool, bool)> {
    connection.query_row(
        &format!("SELECT archived_at IS NOT NULL, EXISTS ({LIVE_CONTINUATION}) FROM session WHERE id = :source"),
        rusqlite::named_params! { ":source": id },
        |row| Ok((row.get(0)?, row.get(1)?)),
    )
}

/// Link a newer session in the same directory; the link is written only after handoff delivery.
pub fn continue_session(
    connection: &Connection,
    new_id: &str,
    old_id: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let changed = connection.execute(
        &format!(
            "UPDATE session SET continuation_of = :source
             WHERE id = :target AND continuation_of IS NULL AND archived_at IS NULL
               AND EXISTS (SELECT 1 FROM session AS old
                           WHERE old.id = :source AND old.archived_at IS NULL
                             AND old.cwd = session.cwd AND old.id < session.id)
               AND NOT EXISTS ({LIVE_CONTINUATION})"
        ),
        rusqlite::named_params! { ":target": new_id, ":source": old_id },
    )?;

    if changed != 1 {
        let continued: bool = connection.query_row(
            &format!("SELECT EXISTS ({LIVE_CONTINUATION})"),
            rusqlite::named_params! { ":source": old_id },
            |row| row.get(0),
        )?;
        if continued {
            return Err(CHAT_CONTINUED_MESSAGE.into());
        }
        return Err("sessions cannot be linked as one chat".into());
    }
    Ok(())
}

const CHAIR_DAYS: &str = "strftime('%Y/%m/%d', created_at - 86400, 'unixepoch'),
                          strftime('%Y/%m/%d', created_at, 'unixepoch'),
                          strftime('%Y/%m/%d', created_at + 86400, 'unixepoch')";

pub struct ContinuationLog {
    pub id: String,
    pub provider: Option<String>,
    pub native_id: Option<String>,
    pub path: Option<String>,
    pub archived: bool,
    pub days: [String; 3],
}

/// Reads each predecessor and its chair log location in one query, oldest first.
pub fn continuation_logs(
    connection: &Connection,
    leaf: &str,
) -> rusqlite::Result<Vec<ContinuationLog>> {
    let mut read = connection.prepare_cached(&format!(
        "WITH RECURSIVE chain(id, cwd, predecessor) AS (
           SELECT id, cwd, continuation_of FROM session WHERE id = ?1
           UNION ALL
           SELECT s.id, s.cwd, s.continuation_of FROM chain
           JOIN session s ON s.id = chain.predecessor AND s.id < chain.id AND s.cwd = chain.cwd
         )
         SELECT s.id, s.continuation_of, s.chair_provider, s.chair_id, s.chair_log,
                s.archived_at IS NOT NULL, {CHAIR_DAYS}
         FROM chain JOIN session s ON s.id = chain.id ORDER BY chain.id",
    ))?;
    let mut rows = read.query([leaf])?;
    let first = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;

    if let Some(missing) = first.get::<_, Option<String>>(1)? {
        if missing < first.get::<_, String>(0)? {
            connection.query_row(
                "SELECT 1 FROM session WHERE id = ?1",
                [&missing],
                |_| Ok(()),
            )?;
        }
        return Err(rusqlite::Error::InvalidQuery);
    }

    let log = |row: &rusqlite::Row<'_>| -> rusqlite::Result<ContinuationLog> {
        Ok(ContinuationLog {
            id: row.get(0)?,
            provider: row.get(2)?,
            native_id: row.get(3)?,
            path: row.get(4)?,
            archived: row.get(5)?,
            days: [row.get(6)?, row.get(7)?, row.get(8)?],
        })
    };

    let mut chain = vec![log(first)?];
    while let Some(row) = rows.next()? {
        chain.push(log(row)?);
    }
    Ok(chain)
}

/// Links new session `new_id` as a branch of `old_id` in the same folder, with the chair session
/// cut from the old one. A chat that already has a chair, a link, or an archive is refused, and so
/// is a parent that is archived, in another folder, or not older. Ids are UUID v7, so `old.id <
/// session.id` keeps a branch younger than its parent and stops a self-link or a cycle.
pub fn branch_session(
    connection: &Connection,
    new_id: &str,
    old_id: &str,
    chair: Option<(&str, &str)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (provider, id) = chair.unzip();
    let changed = connection.execute(
        "UPDATE session SET branch_of = ?2, chair_provider = coalesce(?3, chair_provider),
                            chair_id = ?4
         WHERE id = ?1 AND branch_of IS NULL AND continuation_of IS NULL
           AND chair_id IS NULL AND archived_at IS NULL
           AND EXISTS (SELECT 1 FROM session AS old
                       WHERE old.id = ?2 AND old.archived_at IS NULL
                         AND old.cwd = session.cwd AND old.id < session.id)",
        (new_id, old_id, provider, id),
    )?;
    if changed != 1 {
        return Err("swarm: the chat cannot be a branch of that chat".into());
    }
    Ok(())
}

/// Names the chair's session. A new one has a new log; a resumed one keeps its log, which a hook
/// that runs beside this one may have just recorded (ADR 0107).
pub fn set_chair(
    connection: &Connection,
    session_id: &str,
    chair: Option<(&str, &str)>,
) -> Result<(), Box<dyn std::error::Error>> {
    let (provider, id) = chair.unzip();
    let changed = connection.execute(
        "UPDATE session SET chair_log = CASE WHEN chair_provider IS ?2 AND chair_id IS ?3
                                             THEN chair_log END,
                            chair_provider = ?2, chair_id = ?3
         WHERE id = ?1",
        (session_id, provider, id),
    )?;
    if changed != 1 {
        return Err(format!("session {session_id} not found").into());
    }
    Ok(())
}

/// Names the chair's CLI before its own id is known. A chair already named keeps its name.
pub fn set_chair_provider(
    connection: &Connection,
    session_id: &str,
    provider: crate::providers::Provider,
) -> Result<(), Box<dyn std::error::Error>> {
    connection.execute(
        "UPDATE session SET chair_provider = ?2 WHERE id = ?1 AND chair_provider IS NULL",
        (session_id, provider.id()),
    )?;
    Ok(())
}

pub fn set_chair_log(
    connection: &Connection,
    session_id: &str,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    // A nested run of the chair's CLI, such as `agy -p` in its shell, never gets here: its hook
    // stops at hooks.rs nested_run. So a new log is the chair's own, also after `/clear`.
    connection.execute(
        "UPDATE session SET chair_log = ?2 WHERE id = ?1",
        (session_id, path.to_string_lossy()),
    )?;
    // An AGY log sits at `brain/<conversation id>/.system_generated/...`, the id `--conversation`
    // resumes and that AGY's hook never names. A home folder can also be named `brain`.
    let parts: Vec<_> = path
        .components()
        .map(|part| part.as_os_str().to_string_lossy())
        .collect();
    if let Some(at) = parts.iter().rposition(|part| part == "brain")
        && let Some(conversation) = parts.get(at + 1)
        && uuid::Uuid::try_parse(conversation).is_ok()
    {
        connection.execute(
            "UPDATE session SET chair_id = ?2 WHERE id = ?1 AND chair_provider = 'agy'",
            (session_id, conversation.as_ref()),
        )?;
    }
    // A Codex rollout file ends in its thread id, which is the chair id that Codex never reports.
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    if let Some(thread) = stem.get(stem.len().saturating_sub(36)..)
        && uuid::Uuid::try_parse(thread).is_ok()
    {
        connection.execute(
            "UPDATE session SET chair_id = ?2
             WHERE id = ?1 AND chair_provider = 'codex' AND chair_id IS NULL",
            (session_id, thread),
        )?;
    }
    Ok(())
}

pub fn set_adapter(
    connection: &Connection,
    session_id: &str,
    adapter: &str,
) -> Result<(), Box<dyn std::error::Error>> {
    let changed = connection.execute(
        "UPDATE session SET adapter = ?2 WHERE id = ?1",
        (session_id, adapter),
    )?;
    if changed != 1 {
        return Err(format!("session {session_id} not found").into());
    }
    Ok(())
}

pub fn adapter_of(
    connection: &Connection,
    session_id: &str,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    Ok(connection.query_row(
        "SELECT adapter FROM session WHERE id = ?1",
        [session_id],
        |row| row.get(0),
    )?)
}

pub fn set_sessions_archived(
    connection: &mut Connection,
    session_ids: &[String],
    archived: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let tx = connection.transaction()?;
    for session_id in session_ids {
        let changed = tx.execute(
            "UPDATE session SET archived_at = CASE WHEN ?2 THEN unixepoch() ELSE NULL END
             WHERE id = ?1",
            (session_id, archived),
        )?;
        if changed != 1 {
            return Err(format!("swarm: no session {session_id}").into());
        }
    }
    tx.commit()?;
    Ok(())
}

#[derive(Debug)]
pub struct SessionRow {
    pub id: String,
    pub talk_mode: Option<TalkMode>,
    pub adapter: Option<String>,
    pub cwd: String,
    pub created_at: i64,
    pub chair_provider: Option<String>,
    pub chair_id: Option<String>,
    pub chair_log: Option<String>,
    pub continuation_of: Option<String>,
    pub branch_of: Option<String>,
    pub chair_days: [String; 3],
    pub agents: i64,
    pub messages: i64,
    pub last_message_at: Option<i64>,
    /// `archived_at` in storage and `archivedAt` on the wire both use Unix seconds.
    pub archived_at: Option<i64>,
}

pub fn sessions(connection: &Connection) -> Result<Vec<SessionRow>, Box<dyn std::error::Error>> {
    sessions_with_archived(connection, false)
}

pub const ARCHIVED_SESSIONS_LIMIT: i64 = 50;

pub fn sessions_with_archived(
    connection: &Connection,
    include_archived: bool,
) -> Result<Vec<SessionRow>, Box<dyn std::error::Error>> {
    let mut statement = connection.prepare(&format!(
        "SELECT session.id, talk_mode, adapter, cwd, session.created_at,
                chair_provider, chair_id, chair_log, continuation_of, {CHAIR_DAYS},
                (SELECT count(*) FROM agent WHERE session_id = session.id),
                (SELECT count(*) FROM message WHERE session_id = session.id),
                (SELECT max(created_at) FROM message WHERE session_id = session.id),
                archived_at, branch_of
         FROM session
         WHERE archived_at IS NULL OR (?1 AND session.id IN (
             SELECT id FROM session WHERE archived_at IS NOT NULL
             ORDER BY archived_at DESC, id DESC LIMIT ?2
         ))
         ORDER BY archived_at IS NOT NULL, coalesce(archived_at, session.created_at) DESC,
                  session.id DESC",
    ))?;
    let rows = statement.query_map((include_archived, ARCHIVED_SESSIONS_LIMIT), |row| {
        Ok(SessionRow {
            id: row.get(0)?,
            talk_mode: TalkMode::parse(&row.get::<_, String>(1)?),
            adapter: row.get(2)?,
            cwd: row.get(3)?,
            created_at: row.get(4)?,
            chair_provider: row.get(5)?,
            chair_id: row.get(6)?,
            chair_log: row.get(7)?,
            continuation_of: row.get(8)?,
            chair_days: [row.get(9)?, row.get(10)?, row.get(11)?],
            agents: row.get(12)?,
            messages: row.get(13)?,
            last_message_at: row.get(14)?,
            archived_at: row.get(15)?,
            branch_of: row.get(16)?,
        })
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
}

/// The folder a session was opened in, or None for an unknown session.
pub fn session_cwd(
    connection: &Connection,
    session_id: &str,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    use rusqlite::OptionalExtension;
    Ok(connection
        .query_row(
            "SELECT cwd FROM session WHERE id = ?1",
            [session_id],
            |row| row.get(0),
        )
        .optional()?)
}

/// A session's folder and when it was archived, in Unix seconds.
pub type CwdAndArchivedAt = (String, Option<i64>);

/// The folder a session was opened in and when it was archived (Unix seconds), or None for an
/// unknown session.
pub fn session_cwd_and_archived_at(
    connection: &Connection,
    session_id: &str,
) -> Result<Option<CwdAndArchivedAt>, Box<dyn std::error::Error>> {
    use rusqlite::OptionalExtension;
    Ok(connection
        .query_row(
            "SELECT cwd, archived_at FROM session WHERE id = ?1",
            [session_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?)
}

#[cfg(test)]
mod tests {
    use super::super::tests::*;
    use super::*;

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
        let chair = |connection: &Connection| -> (Option<String>, Option<String>) {
            connection
                .query_row(
                    "SELECT chair_id, chair_log FROM session WHERE id = ?1",
                    [&session],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap()
        };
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
        let log = |connection: &Connection| -> Option<String> {
            connection
                .query_row(
                    "SELECT chair_log FROM session WHERE id = ?1",
                    [&session],
                    |r| r.get(0),
                )
                .unwrap()
        };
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
}
