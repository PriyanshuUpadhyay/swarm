"""Durable, single-writer reservations for Slack monitor thread posts."""

from __future__ import annotations

from dataclasses import asdict, dataclass
import json
import sqlite3
import time

from flow_monitor import monitor_private_meta_key
from flow_store import Store


def post_key(item_key: str) -> str:
    return f"monitor_post:{item_key}"


def private_keys(item_key: str, session_id: str) -> tuple[str, str]:
    return monitor_private_meta_key(item_key), monitor_private_meta_key(session_id)


def _review_key(item_key: str, digest: str) -> str:
    return f"monitor_review:{item_key}:{digest}"


def needs_review(store: Store, item_key: str, digest: str) -> bool:
    return store.get_meta(_review_key(item_key, digest)) is not None


@dataclass
class MonitorPost:
    digest: str
    draft_pr_url: str | None
    session_id: str = ""  # Older reservations had no owner. Never attach them to a new chat.
    turn: str | None = None
    public_digest: str | None = None
    attempts: int = 1
    cursor: str | None = None

    @classmethod
    def decode(cls, pending: str) -> MonitorPost:
        state = cls(**json.loads(pending))
        if not isinstance(state.digest, str) or not state.digest:
            raise ValueError("missing monitor reply digest")
        for value in (state.session_id, state.turn, state.public_digest, state.draft_pr_url, state.cursor):
            if value is not None and not isinstance(value, str):
                raise ValueError("invalid monitor reservation field")
        return state

    def _current(self, db: sqlite3.Connection, item_key: str) -> bool:
        return db.execute(
            "SELECT 1 FROM threads WHERE item_key = ? AND source = 'slack_monitor' "
            "AND swarm_session_id = ? AND status IN ('open', 'waiting') "
            "AND (SELECT value FROM meta WHERE key = ?) IS ?",
            (item_key, self.session_id, f"monitor_turn:{item_key}", self.turn),
        ).fetchone() is not None

    def _private(self, db: sqlite3.Connection, item_key: str) -> bool:
        return db.execute(
            "SELECT 1 FROM meta WHERE key IN (?, ?)", private_keys(item_key, self.session_id)
        ).fetchone() is not None

    def _close(self, db: sqlite3.Connection, item_key: str, status: str) -> None:
        db.execute(
            "UPDATE threads SET status = ?, replied_unix_secs = ?, "
            "last_delivered_hash = ?, draft_pr_url = COALESCE(?, draft_pr_url) WHERE item_key = ?",
            (status, int(time.time()), self.digest if status == "replied" else None,
             self.draft_pr_url if status == "replied" else None, item_key),
        )

    def reserve(self, store: Store, item_key: str) -> bool:
        with store.write_tx() as db:
            if not self._current(db, item_key) or self._private(db, item_key):
                return False

            # The tracking tag covers the full reply, including private Verification.
            # A new tag alone must not cause the same public body to be posted twice.
            previous = db.execute(
                "SELECT value FROM meta WHERE key = ?", (f"monitor_public:{item_key}",)
            ).fetchone()
            if previous:
                digest, _, status = previous["value"].partition(":")
                if digest == self.public_digest and status in ("replied", "delivery_failed"):
                    self._close(db, item_key, status)
                    return False

            return db.execute(
                "INSERT OR IGNORE INTO meta(key, value) VALUES(?, ?)",
                (post_key(item_key), json.dumps(asdict(self))),
            ).rowcount == 1

    def save(self, store: Store, item_key: str) -> None:
        store.set_meta(post_key(item_key), json.dumps(asdict(self)))

    def finish(self, store: Store, item_key: str, *, confirmed: bool) -> None:
        # Archive uncertainty separately from the active read-back. A restart must
        # neither resend that answer (even privately) nor block a different one.
        status = "replied" if confirmed else "delivery_failed"
        with store.write_tx() as db:
            if not confirmed:
                db.execute(
                    "INSERT OR REPLACE INTO meta(key, value) SELECT ?, value FROM meta WHERE key = ?",
                    (_review_key(item_key, self.digest), post_key(item_key)),
                )
            if self.public_digest:
                db.execute(
                    "INSERT OR REPLACE INTO meta(key, value) VALUES(?, ?)",
                    (f"monitor_public:{item_key}", f"{self.public_digest}:{status}"),
                )
            if self._current(db, item_key):
                # Without a digest we cannot filter a later DM by content. Fail
                # this turn even if a follow-up latched privacy but never reopened.
                if self.digest == "unknown" or not self._private(db, item_key):
                    self._close(db, item_key, status)
                elif confirmed:
                    # The follow-up POST can have succeeded before its reopen is visible.
                    db.execute(
                        "UPDATE threads SET last_delivered_hash = ? WHERE item_key = ?",
                        (self.digest, item_key),
                    )
            db.execute("DELETE FROM meta WHERE key = ?", (post_key(item_key),))
