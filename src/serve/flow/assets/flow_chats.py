"""Flow Lead chat listings and the shared session checks for follow-ups."""

from __future__ import annotations

import os
from typing import Any

from flow_clients import SwarmClient, chair_of
from flow_lead import is_lead_title, lead_session_ids
from flow_store import Store

DEFAULT_LIST_LIMIT = 30
DEFAULT_ARCHIVED_LIMIT = 20


def sessions(snapshot: dict[str, Any]):
    def by_id(key: str) -> dict[str, dict[str, Any]]:
        return {s["id"]: s for s in snapshot.get(key) or [] if isinstance(s, dict) and s.get("id")}

    active, archived = by_id("sessions"), by_id("archived")
    # Only an unarchived successor blocks its source (store::continuation_source_state).
    newer = {s["continuation_of"] for s in active.values() if s.get("continuation_of")}
    return active, archived, newer


def chat_state(
    snapshot: dict[str, Any], session: dict[str, Any], archived: bool,
) -> dict[str, Any]:
    sid = session["id"]
    _, alive, state = chair_of((snapshot.get("agents") or {}).get(sid) or [])
    cwd = session.get("cwd") or ""
    exists = bool(cwd and os.path.isdir(cwd))
    saved = session.get("chair_provider") and session.get("chair_id")
    adapter = session.get("adapter")
    # A stopped chair can acquire the default adapter at launch. A live send cannot.
    compatible = adapter == "tmux-swarm" or (adapter is None and not alive)
    return {
        "session_id": sid, "archived": archived, "cwd": cwd, "cwd_exists": exists,
        "chair_alive": alive, "chair_state": state,
        "resumable": exists and compatible and (alive or bool(saved)),
    }


def _flow_fields(row: dict[str, Any]) -> dict[str, str]:
    return {
        "flow_item_key": row.get("item_key") or "",
        "flow_source": row.get("source") or "",
        "flow_status": row.get("status") or "",
        "source_url": row.get("source_url") or "",
        "draft_pr_url": row.get("draft_pr_url") or "",
    }


def archive_titles(swarm: SwarmClient) -> dict[str, str]:
    return {s["id"]: s.get("title") or "" for s in swarm.list_archived_sessions() if s.get("id")}


def list_chats(
    store: Store, swarm: SwarmClient, limit: int = DEFAULT_LIST_LIMIT,
    archived_limit: int = DEFAULT_ARCHIVED_LIMIT,
) -> dict[str, Any]:
    snapshot = swarm.get_snapshot()
    active, archived, newer = sessions(snapshot)
    leads = lead_session_ids(store)
    flow = {r["swarm_session_id"]: r for r in store.list_recent_threads(limit=100)
            if r.get("swarm_session_id")}

    tree = swarm.get_tree()
    workspaces = tree.get("workspaces") or {}

    def branch(path: str, session: dict[str, Any]) -> str:
        return (workspaces.get(path) or {}).get("branch") or session.get("branch") or ""

    rows = []
    for chat in tree.get("chats") or []:
        if not isinstance(chat, dict) or is_lead_title(chat.get("title") or ""):
            continue
        sel = chat.get("selection") if isinstance(chat.get("selection"), dict) else {}
        sid = sel.get("chat")
        if not sid or sid in leads or sid in newer or sid in archived or chat.get("archived"):
            continue
        session = active.get(sid) or {}
        path = sel.get("workspace") or session.get("workspace") or ""

        rows.append({
            "session_id": sid,
            **_flow_fields(flow.get(sid, {})),
            "title": chat.get("title") or sid,
            "workspace": path, "branch": branch(path, session),
            "status": chat.get("status") or "",
            "age": chat.get("age") or "",
            "fields": [f["text"] for f in chat.get("fields") or [] if isinstance(f, dict) and f.get("text")],
        })

    for row in store.list_starting_threads():
        rows.insert(0, {
            **chat_state(snapshot, {"id": ""}, False),
            **_flow_fields(row),
            "title": row.get("chat_title") or row["item_key"],
            "workspace": row.get("swarm_workspace") or "",
            "branch": branch(row.get("swarm_workspace") or "", {}),
            "status": "starting", "chair_state": "starting", "age": "0s", "fields": [],
        })

    visible = rows[:max(0, limit)]
    for row in visible:
        sid = row["session_id"]
        if sid:
            row.update(chat_state(snapshot, active.get(sid) or {"id": sid}, False))

    recent = [s for sid, s in archived.items() if sid not in leads and sid not in newer]
    titles = {}
    if recent and archived_limit > 0:
        try:
            titles = archive_titles(swarm)
        except (RuntimeError, OSError):
            pass  # History is still readable. Follow-up rechecks the title before activation.

    recent = [s for s in recent if not is_lead_title(titles.get(s["id"]) or s.get("title") or "")]
    recent.sort(key=lambda s: s.get("archivedAt") or 0, reverse=True)
    page = recent[:max(0, archived_limit)]

    archive_rows = []
    for session in page:
        sid = session["id"]
        path = session.get("workspace") or session.get("cwd") or ""
        archive_rows.append({
            **chat_state(snapshot, session, True),
            **_flow_fields(flow.get(sid, {})),
            "title": titles.get(sid) or session.get("title") or flow.get(sid, {}).get("chat_title") or sid,
            "workspace": path, "branch": branch(path, session),
            "project": session.get("project") or "",
            "archived_unix_secs": session.get("archivedAt") or 0,
        })

    return {
        "chats": visible,
        "total": len(rows),
        "truncated": len(rows) > len(visible),
        "archived_chats": archive_rows,
        "archived_total": len(recent),
        "archive_window_full": bool(snapshot.get("archive_window_full")),
        "archived_truncated": len(recent) > len(page),
    }
