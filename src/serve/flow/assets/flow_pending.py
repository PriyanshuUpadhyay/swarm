"""Unanswered Flow Lead queue resolution shared with flow_ctl pending-events."""

from __future__ import annotations

import sqlite3
import threading
from typing import Any

LEAD_DECISION_DISPOSITIONS = (
    "lead_spawned",
    "lead_followup",
    "lead_notified_dm",
    "review_chat_starting",
)


def _strip_at_suffix(text: str) -> str | None:
    head, sep, tail = text.rpartition("@")
    if sep and head and tail and tail.isdigit():
        return head
    return None


def parse_decision_item_key(event_key: str) -> str | None:
    if event_key.startswith("lead_skip:"):
        rest = event_key[len("lead_skip:"):]
        key = _strip_at_suffix(rest) or rest
        return key or None
    if event_key.startswith("lead_notify_dm:"):
        return _strip_at_suffix(event_key[len("lead_notify_dm:"):])
    if event_key.startswith("lead_followup:"):
        rest = event_key[len("lead_followup:"):]
        key, sep, _ = rest.rpartition(":")
        return key if (sep and key) else None
    return None


def list_unanswered_lead_events(
    conn: sqlite3.Connection, lock: threading.Lock, limit: int = 50
) -> tuple[list[dict[str, Any]], int]:
    """Return pending/starting queue rows plus delivered rows with no later Lead decision."""
    with lock:
        live = [
            dict(r)
            for r in conn.execute(
                "SELECT * FROM lead_queue WHERE status IN ('pending', 'starting') "
                "ORDER BY created_unix_secs ASC, id ASC LIMIT 500"
            ).fetchall()
        ]
        delivered = [
            dict(r)
            for r in conn.execute(
                "SELECT * FROM lead_queue WHERE status = 'delivered' "
                "ORDER BY id DESC LIMIT 500"
            ).fetchall()
        ]

        unresolved: list[dict[str, Any]] = []
        if delivered:
            min_created = min(int(r["created_unix_secs"]) for r in delivered)
            in_clause = ", ".join(f"'{d}'" for d in LEAD_DECISION_DISPOSITIONS)
            dec_rows = conn.execute(
                "SELECT event_key, item_key, received_unix_secs FROM events "
                f"WHERE received_unix_secs >= ? AND (disposition IN ({in_clause}) "
                "OR (disposition >= 'lead_skipped:' AND disposition < 'lead_skipped;'))",
                (min_created,),
            ).fetchall()
            thread_rows = conn.execute(
                "SELECT item_key, created_unix_secs FROM threads "
                "WHERE status != 'seeded' AND created_unix_secs >= ?",
                (min_created,),
            ).fetchall()

            latest_dec: dict[str, int] = {}
            for r in dec_rows:
                key = parse_decision_item_key(str(r["event_key"])) or r["item_key"]
                if key:
                    ts = int(r["received_unix_secs"])
                    if ts > latest_dec.get(key, -1):
                        latest_dec[key] = ts
            for r in thread_rows:
                key = str(r["item_key"])
                ts = int(r["created_unix_secs"])
                if ts > latest_dec.get(key, -1):
                    latest_dec[key] = ts

            for row in delivered:
                handoff_ts = (
                    int(row["delivered_unix_secs"])
                    if row["delivered_unix_secs"] is not None
                    else int(row["created_unix_secs"])
                )
                if latest_dec.get(str(row["item_key"]), -1) < handoff_ts:
                    unresolved.append(row)

        combined = [*live, *unresolved]
        return combined[:limit], len(combined)
