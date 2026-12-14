"""SQLite store for the Swarm-native Flow bridge."""

from __future__ import annotations

from collections.abc import Iterator
from contextlib import contextmanager
import os
import pathlib
import re
import sqlite3
import threading
import time
from typing import Any

SCHEMA_PATH = pathlib.Path(__file__).resolve().with_name("schema.sql")
SQLITE_BUSY_TIMEOUT_SECS = 15.0
THREADS_TABLE_RE = re.compile(
    r"CREATE\s+TABLE\s+IF\s+NOT\s+EXISTS\s+threads\s*\((.*?)\);",
    re.DOTALL | re.IGNORECASE,
)


def iso_utc(unix_secs: float | None = None) -> str:
    ts = time.time() if unix_secs is None else unix_secs
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(ts))


def _has_blocking_columns(info: list[sqlite3.Row], schema_set: set[str]) -> bool:
    return any(
        r["name"] not in schema_set and r["notnull"] and r["dflt_value"] is None for r in info
    )


def _schema_thread_columns(schema_sql: str) -> tuple[str | None, list[tuple[str, str]]]:
    """Derive threads table body and columns directly from schema.sql for in-place DB upgrades."""
    match = THREADS_TABLE_RE.search(schema_sql)
    if not match:
        return None, []
    body = match.group(1)
    cols: list[tuple[str, str]] = []
    for raw_line in body.splitlines():
        line = raw_line.strip().rstrip(",")
        if not line or line.upper().startswith(("PRIMARY ", "FOREIGN ", "UNIQUE ", "CHECK ")):
            continue
        parts = line.split(None, 1)
        if len(parts) == 2:
            cols.append((parts[0], parts[1]))
    return body, cols


class Store:
    def __init__(self, db_path: pathlib.Path) -> None:
        self.db_path = db_path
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
        self._init_schema()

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

    def _rebuild_threads_table(self, threads_body: str, schema_col_names: list[str]) -> None:
        """Rebuild a legacy threads table with blocking NOT NULL columns to match schema.sql."""
        self._conn.execute("PRAGMA foreign_keys = OFF")

        try:
            with self._immediate_tx():
                info = self._conn.execute("PRAGMA table_info(threads)").fetchall()

                if _has_blocking_columns(info, set(schema_col_names)):
                    live_existing = {r["name"] for r in info}
                    shared = [col for col in schema_col_names if col in live_existing]
                    cols_sql = ", ".join(shared)
                    self._conn.execute("DROP TABLE IF EXISTS threads_new")
                    self._conn.execute(f"CREATE TABLE threads_new ({threads_body})")
                    self._conn.execute(
                        f"INSERT INTO threads_new ({cols_sql}) SELECT {cols_sql} FROM threads"
                    )
                    self._conn.execute("DROP TABLE threads")
                    self._conn.execute("ALTER TABLE threads_new RENAME TO threads")
        finally:
            self._conn.execute("PRAGMA foreign_keys = ON")

    def _init_schema(self) -> None:
        schema_sql = SCHEMA_PATH.read_text(encoding="utf-8")
        threads_body, schema_cols = _schema_thread_columns(schema_sql)
        schema_col_names = [name for name, _ in schema_cols]
        schema_set = set(schema_col_names)

        with self._lock:
            self._conn.execute("PRAGMA foreign_keys = ON")
            self._conn.execute("PRAGMA journal_mode = WAL")

            # Upgrade legacy threads tables (rebuild if an obsolete NOT NULL column blocks
            # inserts, otherwise add missing columns) before creating indexes.
            info = self._conn.execute("PRAGMA table_info(threads)").fetchall()

            if info:
                if threads_body and _has_blocking_columns(info, schema_set):
                    self._rebuild_threads_table(threads_body, schema_col_names)
                else:
                    existing = {r["name"] for r in info}
                    for col_name, col_def in schema_cols:
                        if col_name not in existing:
                            self._conn.execute(
                                f"ALTER TABLE threads ADD COLUMN {col_name} {col_def}"
                            )

            self._conn.executescript(schema_sql)
            self._conn.commit()

    def close(self) -> None:
        with self._lock:
            self._conn.close()

    def get_meta(self, key: str) -> str | None:
        with self._lock:
            row = self._conn.execute("SELECT value FROM meta WHERE key = ?", (key,)).fetchone()
            return row["value"] if row else None

    def set_meta(self, key: str, value: str) -> None:
        with self._lock:
            self._conn.execute(
                "INSERT INTO meta(key, value) VALUES(?, ?) "
                "ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                (key, value),
            )
            self._conn.commit()

    def delete_meta(self, key: str) -> None:
        with self._lock:
            self._conn.execute("DELETE FROM meta WHERE key = ?", (key,))
            self._conn.commit()

    def ensure_initial_watermarks(self, now_unix_secs: float | None = None) -> None:
        if self.get_meta("linear_last_poll_iso") is None:
            self.set_meta("linear_last_poll_iso", iso_utc(now_unix_secs))

    def has_event(self, event_key: str) -> bool:
        with self._lock:
            row = self._conn.execute(
                "SELECT 1 FROM events WHERE event_key = ?", (event_key,)
            ).fetchone()
            return row is not None

    def record_event(
        self,
        event_key: str,
        source: str,
        disposition: str,
        item_key: str | None = None,
        now_unix_secs: int | None = None,
    ) -> bool:
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs

        with self._lock:
            cur = self._conn.execute(
                "INSERT OR IGNORE INTO events(event_key, item_key, source, received_unix_secs, disposition) "
                "VALUES(?, ?, ?, ?, ?)",
                (event_key, item_key, source, ts, disposition),
            )
            self._conn.commit()
            return cur.rowcount == 1

    def enqueue_lead_event(
        self,
        *,
        event_key: str,
        source: str,
        item_key: str,
        title: str,
        payload: str,
        now_unix_secs: int | None = None,
    ) -> bool:
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs

        with self._lock:
            cur = self._conn.execute(
                "INSERT OR IGNORE INTO lead_queue("
                "event_key, source, item_key, title, payload, status, created_unix_secs"
                ") VALUES(?, ?, ?, ?, ?, 'pending', ?)",
                (event_key, source, item_key, title, payload, ts),
            )
            self._conn.commit()
            return cur.rowcount == 1

    def list_pending_lead_events(self, limit: int = 5) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM lead_queue WHERE status = 'pending' ORDER BY id ASC LIMIT ?",
                (limit,),
            ).fetchall()
            return [dict(r) for r in rows]

    def claim_pending_lead_events(
        self, ids: list[int], now_unix_secs: int | None = None
    ) -> list[dict[str, Any]]:
        """Atomically claim still-pending queue IDs as 'starting' so concurrent dismisses cannot race delivery."""
        if not ids:
            return []
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs
        marks = ",".join("?" for _ in ids)

        with self._lock:
            with self._immediate_tx():
                rows = self._conn.execute(
                    f"SELECT * FROM lead_queue WHERE status = 'pending' AND id IN ({marks}) ORDER BY id ASC",
                    ids,
                ).fetchall()
                claimed = [dict(r) for r in rows]

                if claimed:
                    claimed_ids = [int(r["id"]) for r in claimed]
                    claimed_marks = ",".join("?" for _ in claimed_ids)
                    self._conn.execute(
                        f"UPDATE lead_queue SET status = 'starting', delivered_unix_secs = ? "
                        f"WHERE status = 'pending' AND id IN ({claimed_marks})",
                        [ts, *claimed_ids],
                    )

            return claimed

    def mark_lead_events_status(
        self,
        ids: list[int],
        status: str,
        now_unix_secs: int | None = None,
        *,
        expected_status: str | None = None,
    ) -> None:
        if not ids:
            return
        ts = None if status == "pending" else (
            int(time.time()) if now_unix_secs is None else now_unix_secs
        )
        marks = ",".join("?" for _ in ids)
        params: list[Any] = [status, ts, *ids]
        guard = ""
        if expected_status is not None:
            guard = " AND status = ?"
            params.append(expected_status)

        with self._lock:
            self._conn.execute(
                f"UPDATE lead_queue SET status = ?, delivered_unix_secs = ? WHERE id IN ({marks}){guard}",
                params,
            )
            self._conn.commit()

    def transition_starting_lead_events(
        self, new_status: str, now_unix_secs: int | None = None
    ) -> int:
        ts = None if new_status == "pending" else (
            int(time.time()) if now_unix_secs is None else now_unix_secs
        )

        with self._lock:
            if new_status == "delivered":
                cur = self._conn.execute(
                    "UPDATE lead_queue "
                    "SET status = ?, delivered_unix_secs = COALESCE(delivered_unix_secs, ?) "
                    "WHERE status = 'starting'",
                    (new_status, ts),
                )
            else:
                cur = self._conn.execute(
                    "UPDATE lead_queue SET status = ?, delivered_unix_secs = ? WHERE status = 'starting'",
                    (new_status, ts),
                )
            self._conn.commit()
            return cur.rowcount

    def get_lead_event(self, event_key: str) -> dict[str, Any] | None:
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM lead_queue WHERE event_key = ?", (event_key,)
            ).fetchone()
            return dict(row) if row else None

    def has_conflicting_lead_header(self, source: str, item_key: str, header: str) -> bool:
        # One key can have several deliveries. A newer one must not hide an older conflict.
        prefix = header + "\n"
        with self._lock:
            row = self._conn.execute(
                "SELECT 1 FROM lead_queue WHERE source = ? AND item_key = ? "
                "AND substr(payload, 1, ?) != ? COLLATE NOCASE LIMIT 1",
                (source, item_key, len(prefix), prefix),
            ).fetchone()
            return row is not None

    def get_thread(self, item_key: str) -> dict[str, Any] | None:
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM threads WHERE item_key = ?", (item_key,)
            ).fetchone()
            return dict(row) if row else None

    def get_thread_by_session(self, session_id: str) -> dict[str, Any] | None:
        if not session_id:
            return None
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM threads WHERE swarm_session_id = ? "
                "ORDER BY created_unix_secs DESC LIMIT 1",
                (session_id,),
            ).fetchone()
            return dict(row) if row else None

    def list_recent_threads(self, limit: int = 100) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM threads WHERE status != 'seeded' "
                "ORDER BY created_unix_secs DESC LIMIT ?",
                (limit,),
            ).fetchall()
            return [dict(r) for r in rows]

    def save_thread(
        self,
        *,
        item_key: str,
        source: str,
        swarm_session_id: str = "",
        swarm_start_id: str | None = None,
        swarm_workspace: str | None = None,
        swarm_role: str | None = None,
        chat_title: str | None = None,
        status: str = "open",
        source_url: str | None = None,
        github_pr_number: int | None = None,
        github_head_oid: str | None = None,
        last_delivered_hash: str | None = None,
        now_unix_secs: int | None = None,
    ) -> None:
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs

        params = {
            "item_key": item_key,
            "source": source,
            "status": status,
            "created_unix_secs": ts,
            "source_url": source_url,
            "github_pr_number": github_pr_number,
            "github_head_oid": github_head_oid,

            "swarm_start_id": swarm_start_id,
            "swarm_session_id": swarm_session_id,
            "swarm_workspace": swarm_workspace,
            "swarm_role": swarm_role,
            "chat_title": chat_title,
            "last_delivered_hash": last_delivered_hash,
        }

        sql = """
            INSERT INTO threads(
                item_key, source, status, created_unix_secs, replied_unix_secs,
                source_url, github_pr_number, github_head_oid, draft_pr_url,
                swarm_start_id, swarm_session_id, swarm_workspace,
                swarm_role, chat_title, waiting_notified, last_delivered_hash
            ) VALUES (
                :item_key, :source, :status, :created_unix_secs, NULL,
                :source_url, :github_pr_number, :github_head_oid, NULL,
                :swarm_start_id, :swarm_session_id, :swarm_workspace,
                :swarm_role, :chat_title, 0, :last_delivered_hash
            )
            ON CONFLICT(item_key) DO UPDATE SET
                source = excluded.source,
                status = excluded.status,
                created_unix_secs = excluded.created_unix_secs,
                source_url = excluded.source_url,
                github_pr_number = COALESCE(excluded.github_pr_number, threads.github_pr_number),
                github_head_oid = COALESCE(excluded.github_head_oid, threads.github_head_oid),
                swarm_start_id = excluded.swarm_start_id,
                swarm_session_id = excluded.swarm_session_id,
                swarm_workspace = excluded.swarm_workspace,
                swarm_role = excluded.swarm_role,
                chat_title = COALESCE(excluded.chat_title, threads.chat_title),
                waiting_notified = 0,
                replied_unix_secs = NULL,
                last_delivered_hash = excluded.last_delivered_hash
        """

        with self._lock:
            self._conn.execute(sql, params)
            self._conn.commit()

    def reopen_for_followup(
        self,
        item_key: str,
        *,
        github_head_oid: str | None = None,
        last_delivered_hash: str | None = None,
        now_unix_secs: int | None = None,
    ) -> None:
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs

        with self._lock:
            self._conn.execute(
                "UPDATE threads SET status = 'open', waiting_notified = 0, replied_unix_secs = NULL, "
                "created_unix_secs = ?, github_head_oid = COALESCE(?, github_head_oid), "
                "last_delivered_hash = COALESCE(?, last_delivered_hash) WHERE item_key = ?",
                (ts, github_head_oid, last_delivered_hash, item_key),
            )
            self._conn.commit()

    def list_starting_threads(self) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM threads WHERE status = 'starting' "
                "AND swarm_start_id IS NOT NULL AND swarm_start_id != ''"
            ).fetchall()
            return [dict(r) for r in rows]

    def resolve_start(
        self, item_key: str, start_id: str, status: str, session_id: str = "", workspace: str | None = None
    ) -> bool:
        # The Lead may have replaced this start while the watcher polled Swarm.
        replied_at = None if status == "open" else int(time.time())
        with self._lock:
            cur = self._conn.execute(
                "UPDATE threads SET status = ?, swarm_session_id = ?, "
                "swarm_workspace = COALESCE(?, swarm_workspace), replied_unix_secs = ? "
                "WHERE item_key = ? AND status = 'starting' AND swarm_start_id = ?",
                (status, session_id, workspace, replied_at, item_key, start_id),
            )
            self._conn.commit()
            return cur.rowcount == 1

    def confirm_monitor_post(
        self, item_key: str, session_id: str, digest: str, draft_pr_url: str | None,
        post_key: str, private_keys: tuple[str, str],
    ) -> None:
        # A public send predates any private latch. Remember its digest without
        # closing a later private turn, even if the Lead reopened it mid-send.
        with self._lock, self._immediate_tx():
            self._conn.execute(
                "UPDATE threads SET last_delivered_hash = ? WHERE item_key = ? AND swarm_session_id = ?",
                (digest, item_key, session_id),
            )
            self._conn.execute(
                "UPDATE threads SET status = 'replied', replied_unix_secs = ?, "
                "draft_pr_url = COALESCE(?, draft_pr_url) WHERE item_key = ? AND swarm_session_id = ? "
                "AND NOT EXISTS (SELECT 1 FROM meta WHERE key IN (?, ?))",
                (int(time.time()), draft_pr_url, item_key, session_id, *private_keys),
            )
            self._conn.execute("DELETE FROM meta WHERE key = ?", (post_key,))

    def list_active_threads(self) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT * FROM threads WHERE status IN ('open', 'waiting') "
                "AND swarm_session_id IS NOT NULL AND swarm_session_id != '' "
                "AND swarm_session_id != 'seeded'"
            ).fetchall()
            return [dict(r) for r in rows]

    def mark_waiting_notified(self, item_key: str) -> None:
        with self._lock:
            self._conn.execute(
                "UPDATE threads SET status = 'waiting', waiting_notified = 1 WHERE item_key = ?",
                (item_key,),
            )
            self._conn.commit()

    def clear_waiting(self, item_key: str) -> None:
        with self._lock:
            self._conn.execute(
                "UPDATE threads SET status = 'open', waiting_notified = 0 WHERE item_key = ?",
                (item_key,),
            )
            self._conn.commit()

    def mark_thread_status(
        self,
        item_key: str,
        status: str,
        draft_pr_url: str | None = None,
        last_delivered_hash: str | None = None,
        now_unix_secs: int | None = None,
    ) -> None:
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs

        with self._lock:
            self._conn.execute(
                "UPDATE threads SET status = ?, replied_unix_secs = ?, "
                "draft_pr_url = COALESCE(?, draft_pr_url), "
                "last_delivered_hash = COALESCE(?, last_delivered_hash) WHERE item_key = ?",
                (status, ts, draft_pr_url, last_delivered_hash, item_key),
            )
            self._conn.commit()
