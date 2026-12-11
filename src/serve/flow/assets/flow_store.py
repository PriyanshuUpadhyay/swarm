"""SQLite store for the Swarm-native Flow bridge."""

from __future__ import annotations

import os
import pathlib
import re
import sqlite3
import threading
import time
from typing import Any

SCHEMA_PATH = pathlib.Path(__file__).resolve().with_name("schema.sql")
LEAD_STATUS_DISPOSITION: dict[str, str] = {
    "pending": "queued_for_lead",
    "starting": "starting_lead",
    "delivered": "sent_to_lead",
    "failed": "lead_failed",
}
THREADS_TABLE_RE = re.compile(
    r"CREATE\s+TABLE\s+IF\s+NOT\s+EXISTS\s+threads\s*\((.*?)\);",
    re.DOTALL | re.IGNORECASE,
)


def iso_utc(unix_secs: float | None = None) -> str:
    ts = time.time() if unix_secs is None else unix_secs
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(ts))


def _schema_thread_columns(schema_sql: str) -> list[tuple[str, str]]:
    """Derive threads column definitions directly from schema.sql for in-place DB upgrades."""
    match = THREADS_TABLE_RE.search(schema_sql)
    if not match:
        return []
    cols: list[tuple[str, str]] = []
    for raw_line in match.group(1).splitlines():
        line = raw_line.strip().rstrip(",")
        if not line or line.upper().startswith(("PRIMARY ", "FOREIGN ", "UNIQUE ", "CHECK ")):
            continue
        parts = line.split(None, 1)
        if len(parts) == 2:
            cols.append((parts[0], parts[1]))
    return cols


class Store:
    def __init__(self, db_path: pathlib.Path) -> None:
        self.db_path = db_path
        db_path.parent.mkdir(parents=True, exist_ok=True)
        self._lock = threading.Lock()
        self._conn = sqlite3.connect(str(db_path), timeout=15.0, check_same_thread=False)
        self._conn.row_factory = sqlite3.Row

        try:
            os.chmod(db_path, 0o600)
        except OSError:
            pass
        self._init_schema()

    def _rebuild_threads_table(self, schema_sql: str, schema_col_names: list[str]) -> None:
        """Rebuild a legacy threads table (e.g. with Paperclip NOT NULL columns) to match schema.sql."""
        match = THREADS_TABLE_RE.search(schema_sql)
        if not match:
            return
        threads_body = match.group(1)

        if self._conn.in_transaction:
            self._conn.commit()
        prev_iso = self._conn.isolation_level
        self._conn.isolation_level = None
        try:
            self._conn.execute("PRAGMA foreign_keys = OFF")
            self._conn.execute("BEGIN IMMEDIATE")
            try:
                live_existing = {
                    row["name"]
                    for row in self._conn.execute("PRAGMA table_info(threads)").fetchall()
                }
                if live_existing - set(schema_col_names):
                    shared = [col for col in schema_col_names if col in live_existing]
                    cols_sql = ", ".join(shared)
                    self._conn.execute("DROP TABLE IF EXISTS threads_new")
                    self._conn.execute(f"CREATE TABLE threads_new ({threads_body})")
                    self._conn.execute(
                        f"INSERT INTO threads_new ({cols_sql}) SELECT {cols_sql} FROM threads"
                    )
                    self._conn.execute("DROP TABLE threads")
                    self._conn.execute("ALTER TABLE threads_new RENAME TO threads")
                self._conn.execute("COMMIT")
            except Exception:
                if self._conn.in_transaction:
                    self._conn.execute("ROLLBACK")
                raise
        finally:
            self._conn.execute("PRAGMA foreign_keys = ON")
            self._conn.isolation_level = prev_iso

    def _init_schema(self) -> None:
        schema_sql = SCHEMA_PATH.read_text(encoding="utf-8")
        schema_cols = _schema_thread_columns(schema_sql)
        schema_col_names = [name for name, _ in schema_cols]

        with self._lock:
            self._conn.execute("PRAGMA busy_timeout = 5000")
            self._conn.execute("PRAGMA journal_mode = WAL")

            existing = {
                row["name"]
                for row in self._conn.execute("PRAGMA table_info(threads)").fetchall()
            }
            if existing:
                if existing - set(schema_col_names):
                    self._rebuild_threads_table(schema_sql, schema_col_names)
                else:
                    for col_name, col_def in schema_cols:
                        if col_name not in existing:
                            self._conn.execute(f"ALTER TABLE threads ADD COLUMN {col_name} {col_def}")

            self._conn.executescript(schema_sql)
            self._conn.execute("PRAGMA foreign_keys = ON")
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

    def mark_lead_events_status(
        self, ids: list[int], status: str, now_unix_secs: int | None = None
    ) -> None:
        if not ids:
            return
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs
        marks = ",".join("?" for _ in ids)
        disposition = LEAD_STATUS_DISPOSITION.get(status)

        with self._lock:
            self._conn.execute(
                f"UPDATE lead_queue SET status = ?, delivered_unix_secs = ? WHERE id IN ({marks})",
                [status, ts, *ids],
            )
            if disposition:
                self._conn.execute(
                    f"UPDATE events SET disposition = ? "
                    f"WHERE event_key IN (SELECT event_key FROM lead_queue WHERE id IN ({marks}))",
                    [disposition, *ids],
                )
            self._conn.commit()

    def transition_starting_lead_events(
        self, new_status: str, now_unix_secs: int | None = None
    ) -> int:
        ts = None if new_status == "pending" else (
            int(time.time()) if now_unix_secs is None else now_unix_secs
        )
        disposition = LEAD_STATUS_DISPOSITION.get(new_status)

        with self._lock:
            if disposition:
                self._conn.execute(
                    "UPDATE events SET disposition = ? "
                    "WHERE event_key IN (SELECT event_key FROM lead_queue WHERE status = 'starting')",
                    (disposition,),
                )
            cur = self._conn.execute(
                "UPDATE lead_queue SET status = ?, delivered_unix_secs = ? WHERE status = 'starting'",
                (new_status, ts),
            )
            self._conn.commit()
            return cur.rowcount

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
                status = excluded.status,
                created_unix_secs = excluded.created_unix_secs,
                source_url = COALESCE(excluded.source_url, threads.source_url),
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

    def attach_started_session(
        self, item_key: str, session_id: str, workspace: str | None
    ) -> None:
        with self._lock:
            self._conn.execute(
                "UPDATE threads SET status = 'open', swarm_session_id = ?, "
                "swarm_workspace = COALESCE(?, swarm_workspace) WHERE item_key = ?",
                (session_id, workspace, item_key),
            )
            self._conn.commit()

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
