//! The check that ends a headless host whose chat no longer needs it.

/// How often a headless host checks whether its chat still needs it.
const STALE_CHECK: std::time::Duration = std::time::Duration::from_secs(60);
/// An archived chat keeps its host this long, so Flow can reuse a recently archived chair. After
/// that Flow launches a new chair, which is slower but works.
const ARCHIVED_HOST_KEEP_S: i64 = 60 * 60;
/// A chat whose folder is gone keeps its host this long. A chair that runs `swarm task drop` on
/// its own worktree removes its folder mid-turn, and this gives it time to report the drop.
const GONE_FOLDER_KEEP: std::time::Duration = std::time::Duration::from_secs(10 * 60);
/// The word in each `list` row of a host that runs this check. A host started by an older binary
/// does not, and keeps its chair however long the chat was archived.
pub(crate) const ENDS_STALE: &str = "ends-stale";

/// Whether a chat no longer needs its host: its folder has been gone longer than
/// [`GONE_FOLDER_KEEP`], as after `swarm task drop`, or it was archived more than
/// [`ARCHIVED_HOST_KEEP_S`] ago. Agents left in such a chat otherwise hold their memory until the
/// next reboot.
fn chat_is_stale(
    gone_for: Option<std::time::Duration>,
    archived_at: Option<i64>,
    now: i64,
) -> bool {
    gone_for.is_some_and(|gone_for| gone_for > GONE_FOLDER_KEEP)
        || archived_at.is_some_and(|at| archived_too_long(at, now))
}

/// Whether a chat archived at `archived_at` was archived too long ago to keep its host. Flow
/// resume uses the same rule, so it never reuses a chair that its host may be ending.
pub(crate) fn archived_too_long(archived_at: i64, now: i64) -> bool {
    now - archived_at > ARCHIVED_HOST_KEEP_S
}

/// Whether `folder` is gone. Only "not found" counts: a stat error, as with no permission on a
/// parent folder, keeps the host, since ending it would hang up live agents. An unmounted volume
/// takes its mount point with it on macOS, so it reads as gone.
fn folder_gone(folder: &std::path::Path) -> bool {
    matches!(folder.try_exists(), Ok(false))
}

/// When a headless host last read its chat, and since when the chat's folder is gone.
pub(super) struct StaleCheck {
    checked: std::time::Instant,
    gone_since: Option<std::time::Instant>,
}

impl StaleCheck {
    /// A check whose first store read is one [`STALE_CHECK`] after `started`.
    pub(super) fn new(started: std::time::Instant) -> StaleCheck {
        StaleCheck {
            checked: started,
            gone_since: None,
        }
    }

    /// Whether the host should end. It reads the store at most once per [`STALE_CHECK`]. An
    /// unknown session or a failed read keeps the host.
    pub(super) fn says_end(&mut self, session: &str) -> bool {
        if self.checked.elapsed() < STALE_CHECK {
            return false;
        }
        self.checked = std::time::Instant::now();
        // The clock is read before the row. Flow's unarchive allows only a short margin past its
        // own clock, and a slow folder stat below must not push this one later than that.
        let now = swarm::now() as i64;

        let Ok(Some((cwd, archived_at))) = read_chat(session) else {
            return false;
        };

        self.gone_since = if folder_gone(std::path::Path::new(&cwd)) {
            self.gone_since.or(Some(self.checked))
        } else {
            None
        };
        chat_is_stale(
            self.gone_since.map(|since| since.elapsed()),
            archived_at,
            now,
        )
    }
}

/// The folder and archive time of `session`, read with no migration: a host can outlive an
/// upgrade that adds one, and the migrating open would then fail at every check. The path does not
/// claim the swarm folder, so a removed home is not made again each minute.
fn read_chat(
    session: &str,
) -> Result<Option<swarm::store::CwdAndArchivedAt>, Box<dyn std::error::Error>> {
    let connection = swarm::store::open_to_read(&swarm::paths::sqlite_db_to_read()?)?;
    swarm::store::session_cwd_and_archived_at(&connection, session)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chat_is_stale_when_its_folder_is_gone_a_while_or_it_was_archived_over_an_hour_ago() {
        let now = 10_000;
        assert!(!chat_is_stale(None, None, now));

        // A chair that dropped its own worktree has time to finish its turn.
        assert!(!chat_is_stale(Some(GONE_FOLDER_KEEP), None, now));
        let longer = GONE_FOLDER_KEEP + std::time::Duration::from_secs(1);
        assert!(chat_is_stale(Some(longer), None, now));

        // A recently archived chair stays for Flow to reuse.
        assert!(!chat_is_stale(None, Some(now - ARCHIVED_HOST_KEEP_S), now));
        let older = now - ARCHIVED_HOST_KEEP_S - 1;
        assert!(chat_is_stale(None, Some(older), now));
    }

    #[test]
    fn only_a_missing_folder_counts_as_gone_not_one_stat_cannot_read() {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("swarm-folder-gone-{}", std::process::id()));
        let locked = root.join("locked");
        std::fs::create_dir_all(locked.join("chat")).unwrap();
        assert!(!folder_gone(&locked.join("chat")));
        assert!(folder_gone(&root.join("missing")));

        // With no search permission on its parent, stat of the folder fails with EACCES.
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        let unreadable = folder_gone(&locked.join("chat"));
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700)).unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        assert!(!unreadable);
    }
}
