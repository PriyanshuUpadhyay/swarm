"""Select prior Flow work by durable identity, never by title or Slack history."""

from __future__ import annotations

import logging
from pathlib import Path
from typing import TYPE_CHECKING, Any, Iterator

from flow_clients import (
    SOURCE_GITHUB_PR, SOURCE_LINEAR, SOURCE_SLACK_MENTION, SOURCE_SLACK_MONITOR,
    chair_of, sanitize_untrusted, short_workspace_label, truncate_text,
)

if TYPE_CHECKING:
    from bridge import Bridge

LOG = logging.getLogger("flow-composio-bridge")
MAX_PRIOR_CHATS = 5
MAX_PRIOR_REPLY_CHARS = 2400
SEEDED_SENTINEL = "seeded"


def archived_session(snapshot: dict[str, Any], sid: str) -> dict[str, Any] | None:
    return next((row for row in snapshot.get("archived") or []
                 if isinstance(row, dict) and row.get("id") == sid), None)


def _has_checkout(session: dict[str, Any]) -> bool:
    cwd = session.get("cwd")
    return bool(cwd and Path(cwd).is_absolute() and Path(cwd).is_dir())


def _can_resume(session: dict[str, Any]) -> bool:
    # Match the saved identity checks in new_chat/flow_resume.rs before reserving a resume.
    return bool(
        _has_checkout(session)
        and session.get("adapter") in (None, "tmux-swarm")
        and session.get("chair_provider") in ("claude", "codex", "agy", "pi")
        and (session.get("chair_id") or "").strip()
    )


def session_status(snapshot: dict[str, Any], session_id: str) -> tuple[bool, bool, str]:
    """Return (session_exists_unarchived, chair_alive, chair_state)."""
    if not session_id or session_id == SEEDED_SENTINEL:
        return False, False, ""
    sessions = snapshot.get("sessions") or []
    exists = any(isinstance(s, dict) and str(s.get("id") or "") == session_id for s in sessions)
    if not exists:
        return False, False, ""
    agents = (snapshot.get("agents") or {}).get(session_id) or []
    _, alive, state = chair_of(agents)
    return True, alive, state


def allows_history(row: dict[str, Any], history_scope: str | None) -> bool:
    return bool(history_scope and row.get("delivery_scope") == history_scope)


def find_target_thread(
    bridge: Bridge,
    item_key: str,
    related_prs: list[int],
    related_linear_keys: list[str],
    snapshot: dict[str, Any],
    history_scope: str | None,
) -> tuple[dict[str, Any] | None, list[dict[str, Any]]]:
    """Prefer an open chat. Only an exact task can reopen a verified archive."""
    # Use the queued scope, not a configuration that can change mid-dispatch.
    scope = item_key[item_key.index("@"):] if "@" in item_key else ""

    current = {
        str(s["id"]): s for s in snapshot.get("sessions") or []
        if isinstance(s, dict) and s.get("id") and s["id"] != SEEDED_SENTINEL
    }
    sessions = list(current)

    def candidates() -> Iterator[dict[str, Any] | None]:
        yield bridge.store.get_thread(item_key)
        if item_key.startswith(f"{SOURCE_SLACK_MENTION}:"):
            yield from bridge.store.linked_threads(item_key, sessions, MAX_PRIOR_CHATS + 1)
        for num in related_prs:
            yield bridge.store.get_thread(f"{SOURCE_GITHUB_PR}:{num}{scope}")
        for lin_key in related_linear_keys:
            yield from bridge.store.linked_threads(f"{SOURCE_LINEAR}:{lin_key}{scope}", sessions, MAX_PRIOR_CHATS + 1)

    replaced = {s.get("continuation_of") for s in snapshot.get("sessions") or [] if isinstance(s, dict)}
    archive = None
    prior: list[dict[str, Any]] = []
    for row in candidates():
        if not row or row["status"] == SEEDED_SENTINEL or row in prior:
            continue
        sid = str(row.get("swarm_session_id") or "")
        if row["source"] == SOURCE_SLACK_MONITOR:
            # Alert output can be posted publicly. Never mix in private tasks.
            continue

        if row["status"] == "starting":
            return row, prior

        session = current.get(sid)
        verified = allows_history(row, history_scope)
        if session and sid not in replaced:
            # A live chair can take a follow-up with delivery revoked.
            if session_status(snapshot, sid)[1]:
                eligible = "cwd" not in session or _has_checkout(session)
            else:
                eligible = verified and _can_resume(session)
            if eligible:
                return row, prior

        if not verified:
            continue
        saved = archived_session(snapshot, sid)
        if saved and sid not in replaced and row["item_key"] == item_key and _can_resume(saved):
            archive = row

        if len(prior) <= MAX_PRIOR_CHATS:
            prior.append(row)

    return archive, prior


def format_related_chats(bridge: Bridge, prior: list[dict[str, Any]]) -> str:
    if not prior:
        return ""
    lines = ["## Related Prior Swarm Chats"]
    for row in prior[:MAX_PRIOR_CHATS]:
        wt = short_workspace_label(row.get("swarm_workspace")) or "n/a"
        sid = str(row.get("swarm_session_id") or "")[:8]
        title = str(row.get("chat_title") or row["item_key"])
        status = str(row.get("status") or "")
        extra = f" · Draft PR: {row['draft_pr_url']}" if row.get("draft_pr_url") else ""
        lines.append(f"- `{row['item_key']}` ({status}, chat `{sid}`, worktree `{wt}`): {title}{extra}")

        # Do not export transcripts to another workspace or Slack destination.
        if row.get("delivery_scope") != bridge.delivery_scope() or not sid:
            continue
        try:
            reply = bridge.swarm.last_assistant_text(row["swarm_session_id"])
        except Exception:
            LOG.exception("could not load prior Flow reply for %s", sid)
            continue
        if reply:
            lines.append("Previous assistant result: " + truncate_text(reply, MAX_PRIOR_REPLY_CHARS))

    if len(prior) > MAX_PRIOR_CHATS:
        lines.append("Additional related chats omitted.")
    return sanitize_untrusted("\n".join(lines))
