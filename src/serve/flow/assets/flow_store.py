"""SQLite store for the Swarm-native deterministic Flow bridge."""

from __future__ import annotations

import json
import pathlib
import re
import sqlite3
import time
from typing import Any

from flow_clients import SOURCE_SLACK_MENTION
from flow_links import backfill_links, thread_link
from flow_queue import DispatchQueue

SCHEMA_PATH = pathlib.Path(__file__).resolve().with_name("schema.sql")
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


class Store(DispatchQueue):
    def __init__(self, db_path: pathlib.Path) -> None:
        super().__init__(db_path)
        self._init_schema()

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

            # Upgrade legacy columns before creating indexes.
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
            backfill_links(self._conn)

    def bind_empty_workspace(self, scope: str) -> str | None:
        # Config may already have changed before this build first opens a legacy
        # DB. Only a fresh store can establish ownership of bare keys.
        with self._lock, self._immediate_tx():
            self._conn.execute(
                "INSERT OR IGNORE INTO meta(key, value) SELECT 'verified_workspace', ? "
                "WHERE NOT EXISTS (SELECT 1 FROM threads) AND NOT EXISTS (SELECT 1 FROM events) "
                "AND NOT EXISTS (SELECT 1 FROM dispatch_queue)", (scope,),
            )
            row = self._conn.execute("SELECT value FROM meta WHERE key = 'verified_workspace'").fetchone()
            return row["value"] if row else None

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
        if self.get_meta("linear_last_poll_iso") is None:
            self.set_meta("linear_last_poll_iso", iso_utc(now_unix_secs))

    def has_event(self, event_key: str) -> bool:
        return self.event_disposition(event_key) is not None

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

    def linked_threads(self, link_key: str, sessions: list[str], limit: int) -> list[dict[str, Any]]:
        # Rank before limiting, or an older live target could be hidden by
        # newer archives. Select only bounded results into Python.
        with self._lock:
            rows = self._conn.execute(
                "SELECT t.* FROM thread_links l JOIN threads t USING(item_key) "
                "WHERE l.link_key = ? AND t.status != 'seeded' "
                "ORDER BY CASE WHEN t.status = 'starting' OR "
                "t.swarm_session_id IN (SELECT value FROM json_each(?)) THEN 0 ELSE 1 END, "
                "t.created_unix_secs DESC, t.item_key LIMIT ?",
                (link_key, json.dumps(sessions), limit),
            )
            return [dict(row) for row in rows]

    def save_thread(
        self,
        *,
        item_key: str,
        source: str,
        event_key: str | None = None,
        swarm_session_id: str = "",
        swarm_start_id: str | None = None,
        swarm_workspace: str | None = None,
        swarm_role: str | None = None,
        delivery_scope: str | None = None,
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
            "delivery_scope": delivery_scope,
            "chat_title": chat_title,
            "last_delivered_hash": last_delivered_hash,
        }

        sql = """
            INSERT INTO threads(
                item_key, source, status, created_unix_secs, replied_unix_secs,
                source_url, github_pr_number, github_head_oid, draft_pr_url,
                swarm_start_id, swarm_session_id, swarm_workspace,
                swarm_role, delivery_scope, chat_title, waiting_notified, last_delivered_hash
            ) VALUES (
                :item_key, :source, :status, :created_unix_secs, NULL,
                :source_url, :github_pr_number, :github_head_oid, NULL,
                :swarm_start_id, :swarm_session_id, :swarm_workspace,
                :swarm_role, :delivery_scope, :chat_title, 0, :last_delivered_hash
            )

            ON CONFLICT(item_key) DO UPDATE SET
                source = excluded.source,
                status = excluded.status,
                created_unix_secs = excluded.created_unix_secs,
                source_url = CASE WHEN threads.source = excluded.source AND excluded.source != 'slack_monitor'
                    THEN COALESCE(excluded.source_url, threads.source_url) ELSE excluded.source_url END,
                github_pr_number = COALESCE(excluded.github_pr_number, threads.github_pr_number),
                github_head_oid = COALESCE(excluded.github_head_oid, threads.github_head_oid),

                swarm_start_id = excluded.swarm_start_id,
                swarm_session_id = excluded.swarm_session_id,
                swarm_workspace = excluded.swarm_workspace,
                swarm_role = excluded.swarm_role,
                delivery_scope = excluded.delivery_scope,
                chat_title = COALESCE(excluded.chat_title, threads.chat_title),
                waiting_notified = 0,
                replied_unix_secs = NULL,
                last_delivered_hash = excluded.last_delivered_hash
        """

        with self._lock, self._immediate_tx():
            self._conn.execute(sql, params)
            self._advance_monitor_turn(item_key)
            link = thread_link(source, item_key, chat_title, source_url)
            if link:
                self._conn.execute(
                    "INSERT OR IGNORE INTO thread_links(link_key, item_key) VALUES(?, ?)", (link, item_key)
                )
            if event_key is not None:
                self._finish_dispatch(event_key, "rule_spawned", item_key)

    def _advance_monitor_turn(self, item_key: str) -> None:
        # Follow-ups can share a timestamp.
        self._conn.execute(
            "INSERT INTO meta(key, value) SELECT 'monitor_turn:' || item_key, 1 FROM threads "
            "WHERE item_key = ? AND source = 'slack_monitor' "
            "ON CONFLICT(key) DO UPDATE SET value = value + 1", (item_key,),
        )

    def reopen_for_followup(
        self,
        item_key: str,
        *,
        event_key: str,
        delivery_scope: str | None = None,
        github_head_oid: str | None = None,
        last_delivered_hash: str | None = None,
        now_unix_secs: int | None = None,
    ) -> None:
        ts = int(time.time()) if now_unix_secs is None else now_unix_secs

        with self._lock, self._immediate_tx():
            self._conn.execute(
                "UPDATE threads SET status = 'open', waiting_notified = 0, replied_unix_secs = NULL, "
                "created_unix_secs = ?, github_head_oid = COALESCE(?, github_head_oid), "
                "delivery_scope = CASE WHEN delivery_scope = ? THEN delivery_scope END, "
                "last_delivered_hash = COALESCE(?, last_delivered_hash) WHERE item_key = ?",
                (ts, github_head_oid, delivery_scope, last_delivered_hash, item_key),
            )
            self._advance_monitor_turn(item_key)

            # Keep the Slack root after its queue row is consumed, without a second worker.
            self._conn.execute(
                "INSERT INTO thread_links(link_key, item_key) "
                "SELECT item_key, ? FROM dispatch_queue WHERE event_key = ? AND source = ? AND item_key != ? "
                "ON CONFLICT DO NOTHING",
                (item_key, event_key, SOURCE_SLACK_MENTION, item_key),
            )
            self._finish_dispatch(event_key, "rule_followup", item_key)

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
        # A new start can replace this one while the watcher polls Swarm.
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

    def delete_meta(self, key: str) -> None:
        with self._lock, self._immediate_tx():
            self._conn.execute("DELETE FROM meta WHERE key = ?", (key,))

    def list_active_threads(self) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._conn.execute(
                "SELECT *, (SELECT value FROM meta WHERE key = 'monitor_turn:' || item_key) AS monitor_turn "
                "FROM threads WHERE status != 'seeded' AND status IN ('open', 'waiting') "
                "AND swarm_session_id IS NOT NULL AND swarm_session_id != '' "
                "AND swarm_session_id != 'seeded' "
                "AND NOT EXISTS (SELECT 1 FROM dispatch_attempts WHERE resume_item_key = threads.item_key)"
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
