"""Workspace identity and durable cross-source chat links."""

from __future__ import annotations

import hashlib
import re
import sqlite3

from flow_clients import LINEAR_KEY_RE, SOURCE_LINEAR, SOURCE_SLACK_MENTION


def workspace_id(cwd: str, repo: str) -> str:
    return hashlib.sha256(f"{cwd}\0{repo}".encode()).hexdigest()


def thread_link(source: str, item_key: str, title: str | None, url: str | None) -> str | None:
    if source == SOURCE_SLACK_MENTION and item_key.count(":") == 3:
        return item_key.rsplit(":", 1)[0]
    if source != SOURCE_LINEAR:
        return None

    # Legacy tickets may only carry the identifier in the issue URL.
    match = re.match(r"\[([^\]]+)\]", title or "")
    if not match or not LINEAR_KEY_RE.fullmatch(match[1]):
        match = re.match(r"[^?#]*/issue/([^/?#]+)", url or "")
    if not match or not LINEAR_KEY_RE.fullmatch(match[1]):
        return None

    suffix = item_key[item_key.index("@"):] if "@" in item_key else ""
    return f"{SOURCE_LINEAR}:{match[1]}{suffix}"


def legacy_root(event_key: str) -> str | None:
    # lead_followup:slack_mention:<channel>:<root>:<message>:<session>@<nonce>
    match = re.fullmatch(r"lead_followup:(slack_mention:[^:]+:[^:]+):[^:]+:[^:]+", event_key)
    return match[1] if match else None


def backfill_links(db: sqlite3.Connection) -> None:
    db.create_function("thread_link", 4, thread_link, deterministic=True)
    db.create_function("legacy_root", 1, legacy_root, deterministic=True)
    # Keep the cursor and its inserts in the same commit. A restart can
    # continue without repeating a large migration or skipping a partial page.
    pages = {
        "threads": (
            "SELECT thread_link(source, item_key, chat_title, source_url), item_key FROM threads "
            "WHERE rowid > ? AND rowid <= ? AND source IN ('linear', 'slack_mention')"
        ),
        "events": (
            "SELECT legacy_root(e.event_key), e.item_key FROM events e JOIN threads t USING(item_key) "
            "WHERE e.rowid > ? AND e.rowid <= ? AND e.disposition = 'lead_followup' "
            "AND e.event_key GLOB 'lead_followup:slack_mention:*'"
        ),
    }

    for table, select in pages.items():
        key = f"thread_links_v2:{table}"
        saved = db.execute("SELECT value FROM meta WHERE key = ?", (key,)).fetchone()
        cursor = saved[0] if saved else "0"

        while cursor != "done":
            end = db.execute(
                f"SELECT MAX(rowid) FROM (SELECT rowid FROM {table} WHERE rowid > ? ORDER BY rowid LIMIT 500)",
                (int(cursor),),
            ).fetchone()[0]
            with db:
                if end is not None:
                    db.execute(
                        "INSERT OR IGNORE INTO thread_links(link_key, item_key) " + select, (int(cursor), end)
                    )
                cursor = str(end) if end is not None else "done"
                db.execute(
                    "INSERT INTO meta(key, value) VALUES(?, ?) "
                    "ON CONFLICT(key) DO UPDATE SET value = excluded.value", (key, cursor)
                )
