"""SQLite store for the Swarm-native Flow bridge."""

from __future__ import annotations

import os
import pathlib
import sqlite3
import threading
import time
from typing import Any

SCHEMA_PATH = pathlib.Path(__file__).resolve().with_name("schema.sql")


def iso_utc(unix_secs: float | None = None) -> str:
    ts = time.time() if unix_secs is None else unix_secs
    return time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime(ts))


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
        schema_sql = SCHEMA_PATH.read_text(encoding="utf-8")

        with self._lock:
            self._conn.execute("PRAGMA foreign_keys = ON")
            self._conn.execute("PRAGMA journal_mode = WAL")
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

    def mark_lead_events_status(
        self, ids: list[int], status: str, now_unix_secs: int | None = None
    ) -> None:
        if not ids:
            return
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs
        marks = ",".join("?" for _ in ids)

        with self._lock:
            self._conn.execute(
                f"UPDATE lead_queue SET status = ?, delivered_unix_secs = ? WHERE id IN ({marks})",
                [status, ts, *ids],
            )
            self._conn.commit()

    def transition_starting_lead_events(
        self, new_status: str, now_unix_secs: int | None = None
    ) -> int:
        ts = None if new_status == "pending" else (
            int(time.time()) if now_unix_secs is None else now_unix_secs
        )

        with self._lock:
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
        slack_channel: str | None = None,
        slack_thread_ts: str | None = None,
        linear_issue_id: str | None = None,
        linear_identifier: str | None = None,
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
            "slack_channel": slack_channel,
            "slack_thread_ts": slack_thread_ts,
            "linear_issue_id": linear_issue_id,
            "linear_identifier": linear_identifier,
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
                item_key, source, slack_channel, slack_thread_ts,
                linear_issue_id, linear_identifier, status, created_unix_secs,
                replied_unix_secs, source_url, github_pr_number, github_head_oid,
                draft_pr_url, swarm_start_id, swarm_session_id, swarm_workspace,
                swarm_role, chat_title, waiting_notified, last_delivered_hash
            ) VALUES (
                :item_key, :source, :slack_channel, :slack_thread_ts,
                :linear_issue_id, :linear_identifier, :status, :created_unix_secs,
                NULL, :source_url, :github_pr_number, :github_head_oid,
                NULL, :swarm_start_id, :swarm_session_id, :swarm_workspace,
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
