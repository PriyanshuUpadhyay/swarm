"""SQLite store for the Swarm-native Flow bridge."""

from __future__ import annotations

import os
import pathlib
import sqlite3
import threading
import time
from typing import Any


class Store:
    def __init__(self, db_path: pathlib.Path) -> None:
        self.db_path = db_path
        db_path.parent.mkdir(parents=True, exist_ok=True)
        self._lock = threading.Lock()
        self._conn = sqlite3.connect(str(db_path), check_same_thread=False)
        self._conn.row_factory = sqlite3.Row
        try:
            os.chmod(db_path, 0o600)
        except OSError:
            pass
        self._init_schema()

    def _init_schema(self) -> None:
        with self._lock:
            self._conn.execute("PRAGMA foreign_keys = ON")
            self._conn.execute("PRAGMA journal_mode = WAL")
            self._conn.executescript(
                """
                CREATE TABLE IF NOT EXISTS threads (
                    item_key TEXT PRIMARY KEY,
                    source TEXT NOT NULL,
                    paperclip_issue_id TEXT NOT NULL DEFAULT '',
                    paperclip_identifier TEXT,
                    slack_channel TEXT,
                    slack_thread_ts TEXT,
                    linear_issue_id TEXT,
                    linear_identifier TEXT,
                    status TEXT NOT NULL,
                    created_unix_secs INTEGER NOT NULL,
                    replied_unix_secs INTEGER
                );
                CREATE TABLE IF NOT EXISTS events (
                    event_key TEXT PRIMARY KEY,
                    item_key TEXT REFERENCES threads(item_key),
                    source TEXT NOT NULL,
                    received_unix_secs INTEGER NOT NULL,
                    disposition TEXT NOT NULL
                );
                CREATE INDEX IF NOT EXISTS idx_events_item_key ON events(item_key);
                CREATE TABLE IF NOT EXISTS outbound_slack (
                    ts TEXT PRIMARY KEY,
                    channel TEXT NOT NULL,
                    thread_ts TEXT NOT NULL,
                    created_unix_secs INTEGER NOT NULL
                );
                CREATE TABLE IF NOT EXISTS meta (
                    key TEXT PRIMARY KEY,
                    value TEXT NOT NULL
                );
                """
            )
            cols = {
                row["name"]
                for row in self._conn.execute("PRAGMA table_info(threads)").fetchall()
            }
            for col_name, col_def in [
                ("source_url", "TEXT"),
                ("github_pr_number", "INTEGER"),
                ("github_head_oid", "TEXT"),
                ("draft_pr_url", "TEXT"),
                ("swarm_start_id", "TEXT"),
                ("swarm_session_id", "TEXT"),
                ("swarm_workspace", "TEXT"),
                ("swarm_role", "TEXT"),
                ("chat_title", "TEXT"),
                ("waiting_notified", "INTEGER NOT NULL DEFAULT 0"),
            ]:
                if col_name not in cols:
                    self._conn.execute(f"ALTER TABLE threads ADD COLUMN {col_name} {col_def}")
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

    def ensure_initial_watermarks(self, now_unix_secs: float | None = None) -> None:
        now = time.time() if now_unix_secs is None else now_unix_secs
        if self.get_meta("linear_last_poll_iso") is None:
            iso = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(now))
            self.set_meta("linear_last_poll_iso", iso)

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

    def get_thread(self, item_key: str) -> dict[str, Any] | None:
        with self._lock:
            row = self._conn.execute(
                "SELECT * FROM threads WHERE item_key = ?", (item_key,)
            ).fetchone()
            return dict(row) if row else None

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
        slack_channel: str | None = None,
        slack_thread_ts: str | None = None,
        linear_issue_id: str | None = None,
        linear_identifier: str | None = None,
        source_url: str | None = None,
        github_pr_number: int | None = None,
        github_head_oid: str | None = None,
        now_unix_secs: int | None = None,
    ) -> None:
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs
        with self._lock:
            self._conn.execute(
                """
                INSERT INTO threads(
                    item_key, source, paperclip_issue_id, paperclip_identifier,
                    slack_channel, slack_thread_ts, linear_issue_id, linear_identifier,
                    status, created_unix_secs, replied_unix_secs,
                    source_url, github_pr_number, github_head_oid, draft_pr_url,
                    swarm_start_id, swarm_session_id, swarm_workspace, swarm_role, chat_title, waiting_notified
                ) VALUES(?, ?, '', NULL, ?, ?, ?, ?, ?, ?, NULL, ?, ?, ?, NULL, ?, ?, ?, ?, ?, 0)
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
                    replied_unix_secs = NULL
                """,
                (
                    item_key,
                    source,
                    slack_channel,
                    slack_thread_ts,
                    linear_issue_id,
                    linear_identifier,
                    status,
                    ts,
                    source_url,
                    github_pr_number,
                    github_head_oid,
                    swarm_start_id,
                    swarm_session_id,
                    swarm_workspace,
                    swarm_role,
                    chat_title,
                ),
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

    def mark_thread_status(
        self,
        item_key: str,
        status: str,
        draft_pr_url: str | None = None,
        now_unix_secs: int | None = None,
    ) -> None:
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs
        with self._lock:
            self._conn.execute(
                "UPDATE threads SET status = ?, replied_unix_secs = ?, "
                "draft_pr_url = COALESCE(?, draft_pr_url) WHERE item_key = ?",
                (status, ts, draft_pr_url, item_key),
            )
            self._conn.commit()

    def record_outbound_slack(
        self, ts: str, channel: str, thread_ts: str, now_unix_secs: int | None = None
    ) -> None:
        if not ts:
            return
        now = int(time.time()) if now_unix_secs is None else now_unix_secs
        with self._lock:
            self._conn.execute(
                "INSERT OR IGNORE INTO outbound_slack(ts, channel, thread_ts, created_unix_secs) "
                "VALUES(?, ?, ?, ?)",
                (ts, channel, thread_ts, now),
            )
            self._conn.commit()
