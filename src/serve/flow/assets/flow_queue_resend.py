"""Shared queue archive, retention, and GitHub PR resend SQL for the Flow store."""

from __future__ import annotations

import sqlite3
import time
from typing import TYPE_CHECKING

from flow_clients import SOURCE_GITHUB_PR

if TYPE_CHECKING:
    from flow_queue import DispatchQueue

RESENDABLE_THREAD_STATUSES = ("start_failed", "ended_empty", "missing")
RESENDABLE_EXIT_DISPOSITIONS = ("dispatch_failed", "dismissed")
STATUS_ALREADY_QUEUED = "already_queued"
ARCHIVE_MAX_ROWS = 500


class ResendRefused(Exception):
    """Raised when a PR resend request fails a durable queue or thread guard."""

    def __init__(self, code: int, message: str) -> None:
        super().__init__(message)
        self.code = code
        self.message = message


def insert_queue_and_archive(
    conn: sqlite3.Connection,
    *,
    item_key: str,
    event_key: str,
    source: str,
    title: str,
    status: str,
    payload_json: str,
    first_seen: int,
    now: int,
    ready_after: int,
) -> None:
    """Insert a dispatch_queue row, mirror its payload to dispatch_archive, and bound retention."""

    conn.execute(
        "INSERT INTO dispatch_queue("
        "item_key, event_key, source, title, status, payload_json, "
        "first_seen_unix_secs, updated_unix_secs, ready_after_unix_secs"
        ") VALUES(?, ?, ?, ?, ?, ?, ?, ?, ?)",
        (item_key, event_key, source, title, status, payload_json, first_seen, now, ready_after),
    )

    conn.execute(
        "INSERT INTO dispatch_archive("
        "event_key, item_key, source, title, payload_json, archived_unix_secs"
        ") VALUES(?, ?, ?, ?, ?, ?) "
        "ON CONFLICT(event_key) DO UPDATE SET "
        "item_key = excluded.item_key, source = excluded.source, title = excluded.title, "
        "payload_json = excluded.payload_json, archived_unix_secs = excluded.archived_unix_secs",
        (event_key, item_key, source, title, payload_json, now),
    )

    # Bound stored payloads while keeping empty-payload uncertain-dismissal tombstones intact.
    conn.execute(
        "DELETE FROM dispatch_archive WHERE payload_json != '' AND event_key IN ("
        "SELECT event_key FROM dispatch_archive WHERE payload_json != '' "
        "ORDER BY archived_unix_secs DESC, event_key DESC LIMIT -1 OFFSET ?"
        ")",
        (ARCHIVE_MAX_ROWS,),
    )


def _is_tombstoned(conn: sqlite3.Connection, event_key: str) -> bool:
    row = conn.execute(
        "SELECT 1 FROM dispatch_archive WHERE event_key = ? AND payload_json = '' LIMIT 1",
        (event_key,),
    ).fetchone()
    return row is not None


def validate_pr_resend(
    conn: sqlite3.Connection, item_key: str, event_key: str | None
) -> str | None:
    """Validate PR resend eligibility; returns STATUS_ALREADY_QUEUED or None, else raises ResendRefused."""
    queued = conn.execute(
        "SELECT status FROM dispatch_queue WHERE item_key = ? "
        "ORDER BY (status = 'uncertain') DESC LIMIT 1",
        (item_key,),
    ).fetchone()
    if queued is not None:
        if queued["status"] == "uncertain":
            raise ResendRefused(409, "This PR has an unconfirmed event in the dispatch queue.")
        return STATUS_ALREADY_QUEUED

    resumed = conn.execute(
        "SELECT 1 FROM dispatch_attempts WHERE resume_item_key = ? LIMIT 1", (item_key,)
    ).fetchone()
    if resumed is not None:
        return STATUS_ALREADY_QUEUED

    thread = conn.execute(
        "SELECT source, status FROM threads WHERE item_key = ?", (item_key,)
    ).fetchone()
    if thread is not None:
        if thread["source"] != SOURCE_GITHUB_PR:
            raise ResendRefused(409, "PR fallback resend only applies to GitHub PR chats.")
        if thread["status"] not in RESENDABLE_THREAD_STATUSES:
            raise ResendRefused(409, f"Cannot resend chat in status '{thread['status']}'.")

    if event_key is not None:
        if not event_key.startswith(f"{item_key}:"):
            raise ResendRefused(400, "event_key does not match item_key.")

        ev = conn.execute(
            "SELECT source, disposition FROM events WHERE event_key = ?", (event_key,)
        ).fetchone()
        if ev is None:
            raise ResendRefused(404, "Flow event not found.")
        if ev["source"] != SOURCE_GITHUB_PR:
            raise ResendRefused(409, "PR fallback resend only applies to GitHub PR events.")
        if ev["disposition"] not in RESENDABLE_EXIT_DISPOSITIONS:
            raise ResendRefused(409, f"Cannot resend event in status '{ev['disposition']}'.")
        if _is_tombstoned(conn, event_key):
            raise ResendRefused(409, "Confirmed dismissal of an uncertain hold cannot be resent.")
        return None

    if thread is None:
        raise ResendRefused(404, "Flow chat not found.")
    return None


def check_pr_resend(store: DispatchQueue, item_key: str, event_key: str | None) -> str | None:
    with store.write_tx() as conn:
        return validate_pr_resend(conn, item_key, event_key)


def requeue_github_pr(
    store: DispatchQueue,
    *,
    item_key: str,
    head_event_key: str,
    title: str,
    payload_json: str,
    exit_event_key: str | None,
    now_unix_secs: float | None,
) -> str:
    """Atomically re-verify eligibility, clear failed-thread gates, and queue the PR."""

    now = int(time.time()) if now_unix_secs is None else int(now_unix_secs)
    with store.write_tx() as conn:
        already = validate_pr_resend(conn, item_key, exit_event_key)
        if already == STATUS_ALREADY_QUEUED:
            return STATUS_ALREADY_QUEUED
        if _is_tombstoned(conn, head_event_key):
            raise ResendRefused(409, "This PR head was dismissed as an uncertain hold and cannot be resent.")

        # Thread, when present, was validated as resendable above in this IMMEDIATE transaction.
        conn.execute(
            "UPDATE threads SET github_head_oid = NULL, swarm_session_id = '' WHERE item_key = ?",
            (item_key,),
        )

        if exit_event_key is not None and exit_event_key != head_event_key:
            conn.execute(
                "UPDATE events SET disposition = 'rule_superseded' WHERE event_key = ?",
                (exit_event_key,),
            )

        conn.execute(
            "INSERT INTO events(event_key, item_key, source, received_unix_secs, disposition) "
            "VALUES(?, NULL, ?, ?, 'queued') "
            "ON CONFLICT(event_key) DO UPDATE SET received_unix_secs = excluded.received_unix_secs, "
            "disposition = 'queued'",
            (head_event_key, SOURCE_GITHUB_PR, now),
        )

        insert_queue_and_archive(
            conn,
            item_key=item_key,
            event_key=head_event_key,
            source=SOURCE_GITHUB_PR,
            title=title,
            status="queued",
            payload_json=payload_json,
            first_seen=now,
            now=now,
            ready_after=now,
        )
        return "queued"
