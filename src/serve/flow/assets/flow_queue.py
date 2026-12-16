"""Durable dispatch claims, retry budgets and resume reservations for the Flow store."""

from __future__ import annotations

from collections.abc import Callable, Iterator
from contextlib import contextmanager, nullcontext
import os
import pathlib
import sqlite3
import time
import threading
from typing import Any

from flow_clients import SOURCE_GITHUB_PR

SQLITE_BUSY_TIMEOUT_SECS = 15.0
ARCHIVE_MAX_ROWS = 500
DISPATCH_BATCH_SIZE = 50
SCAN_LIMIT = 2 * DISPATCH_BATCH_SIZE

# UNION counts an open chair and its reservation once. The explicit seeded
# exclusion lets SQLite use the partial idx_threads_active index.
_IN_FLIGHT_COUNT = """
    SELECT COUNT(*) FROM (
        SELECT item_key FROM threads WHERE status != 'seeded' AND status IN ('starting', 'open', 'waiting')
        UNION
        SELECT resume_item_key FROM dispatch_attempts WHERE resume_item_key IS NOT NULL
        UNION
        SELECT q.item_key FROM dispatch_queue q LEFT JOIN dispatch_attempts a USING(event_key)
        WHERE q.status IN ('uncertain', 'dispatching') AND a.resume_item_key IS NULL
    )
"""


class _ClaimDeferred(Exception):
    """Roll back the provisional reservation and any delivery revocation."""


class StoreBusyError(Exception):
    """Store lock or SQLite busy wait exceeded a request deadline."""


def insert_queue_and_archive(
    conn: sqlite3.Connection, *, item_key: str, event_key: str, source: str, title: str,
    status: str, payload_json: str, first_seen: int, now: int, ready_after: int,
) -> None:
    """Insert into dispatch_queue, archive payload_json, and prune oldest non-tombstone rows."""
    conn.execute(
        "INSERT INTO dispatch_queue(item_key, event_key, source, title, status, payload_json, "
        "first_seen_unix_secs, updated_unix_secs, ready_after_unix_secs) VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (item_key, event_key, source, title, status, payload_json, first_seen, now, ready_after),
    )
    conn.execute(
        "INSERT INTO dispatch_archive(event_key, item_key, source, title, payload_json, archived_unix_secs) "
        "VALUES(?, ?, ?, ?, ?, ?) ON CONFLICT(event_key) DO UPDATE SET item_key = excluded.item_key, "
        "source = excluded.source, title = excluded.title, payload_json = excluded.payload_json, "
        "archived_unix_secs = excluded.archived_unix_secs",
        (event_key, item_key, source, title, payload_json, now),
    )
    conn.execute(
        "DELETE FROM dispatch_archive WHERE payload_json != '' AND event_key IN ("
        "SELECT event_key FROM dispatch_archive WHERE payload_json != '' "
        "ORDER BY archived_unix_secs DESC, event_key DESC LIMIT -1 OFFSET ?)",
        (ARCHIVE_MAX_ROWS,),
    )


class DispatchQueue:
    def __init__(self, db_path: pathlib.Path) -> None:
        self.db_path = db_path
        self._scan_cursor = (0, 0)
        db_path.parent.mkdir(parents=True, exist_ok=True)
        self._lock = threading.Lock()
        self._conn = sqlite3.connect(
            str(db_path), timeout=SQLITE_BUSY_TIMEOUT_SECS, check_same_thread=False
        )
        self._conn.row_factory = sqlite3.Row

        try:
            os.chmod(db_path, 0o600)
        except OSError:
            pass

    @contextmanager
    def _immediate_tx(self) -> Iterator[None]:
        prev_iso = self._conn.isolation_level
        self._conn.isolation_level = None

        try:
            self._conn.execute("BEGIN IMMEDIATE")
            yield
            self._conn.execute("COMMIT")
        except Exception:
            if self._conn.in_transaction:
                self._conn.execute("ROLLBACK")
            raise
        finally:
            self._conn.isolation_level = prev_iso

    @contextmanager
    def write_tx(self, *, deadline: float | None = None) -> Iterator[sqlite3.Connection]:
        if deadline is None:
            with self._lock, self._immediate_tx():
                yield self._conn
            return

        wait = deadline - time.monotonic()
        if wait <= 0 or not self._lock.acquire(timeout=wait):
            raise StoreBusyError("store lock busy")

        try:
            remaining_ms = max(1, int((deadline - time.monotonic()) * 1000))
            self._conn.execute(f"PRAGMA busy_timeout = {remaining_ms}")
            try:
                with self._immediate_tx():
                    yield self._conn
            except sqlite3.OperationalError as exc:
                if "locked" in str(exc).lower() or "busy" in str(exc).lower():
                    raise StoreBusyError(str(exc)) from exc
                raise
            finally:
                self._conn.execute(f"PRAGMA busy_timeout = {int(SQLITE_BUSY_TIMEOUT_SECS * 1000)}")
        finally:
            self._lock.release()

    def _supersede_pending_pr(self, item_key: str, keep_event_key: str | None = None) -> sqlite3.Row | None:
        # Do not discard a POST in progress: only a definite rejection may
        # settle as superseded. Success and unknown outcomes still own the claim.
        self._conn.execute(
            "UPDATE events SET disposition = 'cancel_requested' WHERE event_key IN ("
            "SELECT event_key FROM dispatch_queue WHERE item_key = ? AND source = ? "
            "AND status = 'dispatching' AND event_key IS NOT ?)",
            (item_key, SOURCE_GITHUB_PR, keep_event_key),
        )

        # A remote resume may outlive the old PR head. Stop its follow-up but
        # preserve the reservation until the owner checks the resumed chat.
        self._conn.execute(
            "UPDATE dispatch_queue SET status = 'uncertain' "
            "WHERE item_key = ? AND source = ? AND event_key IS NOT ? AND "
            "(status = 'resuming' OR (status = 'queued' AND EXISTS ("
            "SELECT 1 FROM dispatch_attempts a WHERE a.event_key = dispatch_queue.event_key "
            "AND a.resume_accepted = 1)))",
            (item_key, SOURCE_GITHUB_PR, keep_event_key),
        )

        pending = self._conn.execute(
            "SELECT event_key, first_seen_unix_secs FROM dispatch_queue "
            "WHERE item_key = ? AND source = ? AND status IN ('debouncing', 'queued') "
            "AND event_key IS NOT ?",
            (item_key, SOURCE_GITHUB_PR, keep_event_key),
        ).fetchone()
        if pending is not None:
            self._conn.execute("DELETE FROM dispatch_queue WHERE event_key = ?", (pending["event_key"],))
            self._conn.execute(
                "UPDATE events SET disposition = 'rule_superseded' WHERE event_key = ?",
                (pending["event_key"],),
            )
        return pending

    def _put_dispatch_event(self, event_key: str, source: str, now: int, disposition: str) -> bool:
        # A force-push or draft can restore a superseded head. Never replay a
        # delivered, dismissed or otherwise settled event.
        cur = self._conn.execute(
            "INSERT INTO events(event_key, source, received_unix_secs, disposition) VALUES(?, ?, ?, ?) "
            "ON CONFLICT(event_key) DO UPDATE SET received_unix_secs = excluded.received_unix_secs, "
            "disposition = excluded.disposition WHERE events.source = ? AND excluded.source = events.source "
            "AND events.disposition = 'rule_superseded'",
            (event_key, source, now, disposition, SOURCE_GITHUB_PR),
        )
        return cur.rowcount == 1

    def reconcile_paused_pr(self, item_key: str, keep_event_key: str | None) -> None:
        with self._lock, self._immediate_tx():
            self._supersede_pending_pr(item_key, keep_event_key)

    def cancel_pending_pr(
        self, item_key: str, event_key: str, skip_reason: str | None, now_unix_secs: float | None
    ) -> None:
        with self._lock, self._immediate_tx():
            self._supersede_pending_pr(item_key)
            if skip_reason is not None:
                now = int(time.time() if now_unix_secs is None else now_unix_secs)
                self._put_dispatch_event(event_key, SOURCE_GITHUB_PR, now, f"rule_skipped: {skip_reason}")

    def upsert_dispatch_event(
        self, *, item_key: str, event_key: str, source: str, title: str, payload_json: str,
        debounce_secs: int = 0, debounce_max_secs: int, now_unix_secs: int | None = None,
    ) -> tuple[bool, str, str | None]:
        """Keep independent messages in arrival order. Only PR heads replace pending work.

        Returns (inserted, queue_status, superseded_event_key).
        """
        now = int(time.time()) if now_unix_secs is None else int(now_unix_secs)
        debounce = max(0, int(debounce_secs))
        max_wait = max(debounce, int(debounce_max_secs))

        with self._lock, self._immediate_tx():
            first_seen = now
            superseded = None
            if source == SOURCE_GITHUB_PR:
                # Even a previously delivered SHA can invalidate a different pending head.
                pending = self._supersede_pending_pr(item_key, keep_event_key=event_key)
                if pending is not None:
                    superseded = pending["event_key"]
                    first_seen = pending["first_seen_unix_secs"]

            ready_after = min(now + debounce, first_seen + max_wait) if debounce > 0 else now
            status = "debouncing" if ready_after > now else "queued"
            if not self._put_dispatch_event(event_key, source, now, status):
                return False, "duplicate", superseded

            insert_queue_and_archive(
                self._conn, item_key=item_key, event_key=event_key, source=source, title=title,
                status=status, payload_json=payload_json, first_seen=first_seen, now=now,
                ready_after=ready_after,
            )
            return True, status, superseded

    def close(self) -> None:
        with self._lock:
            self._conn.close()

    def promote_ready_debounced(self, now_unix_secs: int) -> None:
        with self._lock:
            self._conn.execute(
                "UPDATE dispatch_queue SET status = 'queued' "
                "WHERE status = 'debouncing' AND ready_after_unix_secs <= ?",
                (now_unix_secs,),
            )
            self._conn.commit()

    def recover_stale_dispatching(self) -> int:
        with self._lock:
            cur = self._conn.execute(
                "UPDATE dispatch_queue SET status = 'uncertain' WHERE status IN ('dispatching', 'resuming')"
            )
            self._conn.commit()
            return cur.rowcount

    def hold_dispatch(self, event_key: str) -> None:
        # The remote operation may already have succeeded. Only a human can release it.
        with self._lock, self._immediate_tx():
            self._conn.execute(
                "UPDATE dispatch_queue SET status = 'uncertain' WHERE event_key = ? "
                "AND status IN ('dispatching', 'resuming')",
                (event_key,),
            )

    def iter_queued_events(self) -> Iterator[dict[str, Any]]:
        """Continue past blocked work, even when every claim was denied."""
        with self._lock:
            rows = self._conn.execute(
                "SELECT q.rowid AS queue_id, q.*, a.failures, a.resume_item_key, a.resume_accepted, "
                "EXISTS (SELECT 1 FROM dispatch_queue p WHERE p.item_key = q.item_key "
                "AND p.status = 'queued' AND (p.first_seen_unix_secs, p.rowid) <= (?, ?)) AS earlier "
                "FROM dispatch_queue q LEFT JOIN dispatch_attempts a USING (event_key) "
                "WHERE q.status = 'queued' AND (q.first_seen_unix_secs, q.rowid) > (?, ?) "
                "ORDER BY q.first_seen_unix_secs, q.rowid LIMIT ?",
                (*self._scan_cursor, *self._scan_cursor, SCAN_LIMIT),
            ).fetchall()

        for row in rows:
            # Earlier pages may still contain a retry. Within this page the
            # dispatcher tracks held keys as each attempt settles.
            if not row["earlier"]:
                yield dict(row)
            self._scan_cursor = (row["first_seen_unix_secs"], row["queue_id"])

        if len(rows) < SCAN_LIMIT:
            self._scan_cursor = (0, 0)

    def count_in_flight_threads(self) -> int:
        with self._lock:
            return self._conn.execute(_IN_FLIGHT_COUNT).fetchone()[0]

    def resuming_items(self) -> set[str]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT resume_item_key FROM dispatch_attempts WHERE resume_item_key IS NOT NULL "
                "UNION SELECT item_key FROM dispatch_queue WHERE status = 'uncertain'"
            )
            return {row["resume_item_key"] for row in rows}

    def revoke_delivery(self, item_key: str, *, db: sqlite3.Connection | None = None) -> None:
        with (nullcontext(db) if db is not None else self.write_tx()) as conn:
            conn.execute("UPDATE threads SET delivery_scope = NULL WHERE item_key = ?", (item_key,))

    def claim_dispatch_event(
        self, event_key: str, *, slot_limit: int, resume_item_key: str | None, resuming: bool,
        revoke_delivery: bool = False, can_post: Callable[[], bool] | None = None,
    ) -> bool:
        """Claim only a still-queued event. A resume keeps its slot across pumps."""
        sql = "UPDATE dispatch_queue SET status = ? WHERE event_key = ? AND status = 'queued'"
        params: tuple[Any, ...] = ("resuming" if resuming else "dispatching", event_key)
        if slot_limit > 0:
            sql += f" AND ({_IN_FLIGHT_COUNT}) < ?"
            params += (slot_limit,)

        try:
            with self.write_tx() as db:
                if not db.execute(sql, params).rowcount:
                    return False

                if resume_item_key is not None:
                    db.execute(
                        "INSERT INTO dispatch_attempts(event_key, resume_item_key) VALUES(?, ?) "
                        "ON CONFLICT(event_key) DO UPDATE SET resume_item_key = excluded.resume_item_key",
                        (event_key, resume_item_key),
                    )
                    if revoke_delivery:
                        self.revoke_delivery(resume_item_key, db=db)

                # Recheck local settings after the writer wait, before committing any changes.
                if can_post is not None and not can_post():
                    raise _ClaimDeferred
        except _ClaimDeferred:
            return False
        return True

    def release_dispatch_event(
        self, event_key: str, now: int, *, failures: int = 0, resumed: bool = False, delay_secs: int = 0
    ) -> None:
        with self._lock, self._immediate_tx():
            cancelled = self._conn.execute(
                "SELECT a.resume_accepted FROM events e LEFT JOIN dispatch_attempts a USING(event_key) "
                "WHERE e.event_key = ? AND e.disposition = 'cancel_requested'", (event_key,)
            ).fetchone()
            if cancelled:
                if cancelled["resume_accepted"]:
                    self._conn.execute(
                        "UPDATE dispatch_queue SET status = 'uncertain' WHERE event_key = ?", (event_key,)
                    )
                else:
                    self._finish_dispatch(event_key, "rule_superseded", None)
                return

            if failures:
                self._conn.execute(
                    "INSERT INTO dispatch_attempts(event_key, failures) VALUES(?, ?) "
                    "ON CONFLICT(event_key) DO UPDATE SET failures = excluded.failures",
                    (event_key, failures),
                )
            if resumed:
                self._conn.execute(
                    "UPDATE dispatch_attempts SET resume_accepted = 1 WHERE event_key = ?", (event_key,)
                )

            self._conn.execute(
                "UPDATE dispatch_queue SET status = 'queued', updated_unix_secs = ?, "
                "ready_after_unix_secs = ? WHERE event_key = ? AND status IN ('dispatching', 'resuming')",
                (now, now + delay_secs, event_key),
            )

    def settle_queued_event(self, event_key: str, disposition: str) -> None:
        """A skip from a stale queue page must not undo a dismissal or supersession."""
        with self._lock, self._immediate_tx():
            held = self._conn.execute(
                "UPDATE dispatch_queue SET status = 'uncertain' WHERE event_key = ? AND status = 'queued' "
                "AND EXISTS (SELECT 1 FROM dispatch_attempts WHERE event_key = ? AND resume_accepted = 1)",
                (event_key, event_key),
            )
            if held.rowcount:
                return

            deleted = self._conn.execute(
                "DELETE FROM dispatch_queue WHERE event_key = ? AND status = 'queued'", (event_key,)
            )
            if deleted.rowcount:
                self._conn.execute(
                    "UPDATE events SET disposition = ? WHERE event_key = ?", (disposition, event_key)
                )

    def hold_unconfirmed_start(
        self, row: dict[str, Any], now: int, *, session: str | None = None, workspace: str | None = None
    ) -> None:
        """Keep the slot until confirmation, including when only the first send is uncertain."""
        status = "send_unconfirmed" if session else "start_unconfirmed"
        key = f"start_confirmation:{row['swarm_start_id']}"
        with self._lock, self._immediate_tx():
            changed = self._conn.execute(
                "UPDATE threads SET status = ?, swarm_session_id = COALESCE(?, swarm_session_id), "
                "swarm_workspace = COALESCE(?, swarm_workspace) "
                "WHERE item_key = ? AND status = 'starting' AND swarm_start_id = ?",
                (status, session, workspace, row["item_key"], row["swarm_start_id"]),
            )
            if not changed.rowcount:
                return

            self._conn.execute(
                "INSERT INTO events(event_key, item_key, source, received_unix_secs, disposition) "
                "VALUES(?, ?, ?, ?, 'uncertain')", (key, row["item_key"], row["source"], now),
            )
            self._conn.execute(
                "INSERT INTO dispatch_queue(item_key, event_key, source, title, status, payload_json, "
                "first_seen_unix_secs, updated_unix_secs, ready_after_unix_secs) "
                "VALUES(?, ?, ?, ?, 'uncertain', '{}', ?, ?, ?)",
                (row["item_key"], key, row["source"], row["chat_title"] or row["item_key"], now, now, now),
            )

    def fail_dispatch_event(self, event_key: str) -> None:
        with self._lock, self._immediate_tx():
            self._finish_dispatch(event_key, "dispatch_failed", None)

    def _finish_dispatch(self, event_key: str, disposition: str, thread_item_key: str | None) -> None:
        """Called inside the transaction that saves or reopens the worker thread."""
        deleted = self._conn.execute(
            "DELETE FROM dispatch_queue WHERE event_key = ? AND status IN ('dispatching', 'resuming')", (event_key,)
        )
        if not deleted.rowcount:
            raise RuntimeError("dispatch claim lost")

        updated = self._conn.execute(
            "UPDATE events SET disposition = ?, item_key = ? WHERE event_key = ?",
            (disposition, thread_item_key, event_key),
        )
        if not updated.rowcount:
            raise RuntimeError("dispatch event missing")

    def event_disposition(self, event_key: str) -> str | None:
        with self._lock:
            row = self._conn.execute(
                "SELECT disposition FROM events WHERE event_key = ?", (event_key,)
            ).fetchone()
            return row["disposition"] if row else None

    def get_dispatch_event(self, item_key: str) -> dict[str, Any] | None:
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM dispatch_queue WHERE item_key = ?", (item_key,)
            ).fetchone()
            return dict(row) if row else None
