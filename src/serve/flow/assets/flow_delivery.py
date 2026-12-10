"""Completion watcher and Slack self-DM delivery helpers for the Swarm Flow bridge."""

from __future__ import annotations

import logging
import re
import time
from typing import TYPE_CHECKING, Any

from flow_clients import (
    extract_draft_pr_url,
    extract_section,
    short_workspace_label,
    truncate_text,
)

if TYPE_CHECKING:
    from bridge import Bridge

REPLY_PREFIX = "[Flow]"
SKIP_MARKER = "ACTION: SKIP"
SOURCE_GITHUB_PR = "github_pr"
SOURCE_SLACK_MENTION = "slack_mention"
SOURCE_LINEAR = "linear"

SECTION_VERDICT = "Verdict"
SECTION_SUMMARY = "Summary"
SECTION_DRAFT_COMMENTS = "Draft Review Comments"
SECTION_DRAFT_REPLY = "Draft Reply"
SECTION_VERIFICATION = "Verification"

# Wire state words emitted by Swarm's AgentState::as_sql (src/agent_state.rs).
WORKING_AGENT_STATES = frozenset({"working"})
BLOCKED_AGENT_STATES = frozenset({"blocked"})
FINISHED_AGENT_STATES = frozenset({"done", "error"})

EMPTY_REPLY_GRACE_SECS = 120
MISSING_SESSION_GRACE_SECS = 180
MAX_START_POLL_FAILURES = 5
MAX_DELIVERY_ATTEMPTS = 5

LOG = logging.getLogger("flow-composio-bridge")


def prompt_section_vars() -> dict[str, str]:
    """Template variables shared between prompt files and completion parsing."""
    return {
        "skip_marker": SKIP_MARKER,
        "section_verdict": SECTION_VERDICT,
        "section_summary": SECTION_SUMMARY,
        "section_draft_comments": SECTION_DRAFT_COMMENTS,
        "section_draft_reply": SECTION_DRAFT_REPLY,
        "section_verification": SECTION_VERIFICATION,
    }


def _message_header(row: dict[str, Any], heading: str) -> list[str]:
    wt = short_workspace_label(row.get("swarm_workspace"))
    sid = str(row.get("swarm_session_id") or "")[:8]
    lines = [heading]
    if wt:
        lines.append(f"Swarm chat: `{wt}` (`{sid}`)")
    if row.get("source_url"):
        lines.append(f"Source: {row['source_url']}")
    return lines


def build_waiting_message(row: dict[str, Any], reply: str) -> str:
    title = str(row.get("chat_title") or row["item_key"])[:120]
    lines = _message_header(row, f"{REPLY_PREFIX} *Needs your input in Swarm:* {title}")
    if reply:
        lines.append("\n" + truncate_text(reply, 1200))
    return "\n".join(lines)


def build_delivery_message(
    row: dict[str, Any], reply: str, draft_pr_url: str | None
) -> str:
    title = str(row.get("chat_title") or row["item_key"])[:120]
    lines = _message_header(row, f"{REPLY_PREFIX} *{title}*")
    if draft_pr_url:
        lines.append(f"Draft PR: {draft_pr_url}")

    if row["source"] == SOURCE_GITHUB_PR:
        verdict = extract_section(reply, SECTION_VERDICT, max_chars=400)
        summary = extract_section(reply, SECTION_SUMMARY, max_chars=1200)
        comments = extract_section(reply, SECTION_DRAFT_COMMENTS, max_chars=1600)
        if verdict:
            lines.append(f"\n*{SECTION_VERDICT}:* {verdict}")
        if summary:
            lines.append(f"\n*{SECTION_SUMMARY}:*\n{summary}")
        if comments:
            lines.append(f"\n*{SECTION_DRAFT_COMMENTS}:*\n{comments}")
        if not (verdict or summary or comments):
            lines.append("\n" + truncate_text(reply, 2400))
        return "\n".join(lines)

    summary = extract_section(reply, SECTION_SUMMARY, max_chars=1000)
    draft_reply = extract_section(reply, SECTION_DRAFT_REPLY, max_chars=1400)
    verification = extract_section(reply, SECTION_VERIFICATION, max_chars=600)
    if summary:
        lines.append(f"\n*{SECTION_SUMMARY}:*\n{summary}")
    if draft_reply:
        lines.append(f"\n*{SECTION_DRAFT_REPLY}:*\n{draft_reply}")
    if verification:
        lines.append(f"\n*{SECTION_VERIFICATION}:*\n{verification}")
    if not (summary or draft_reply):
        lines.append("\n" + truncate_text(reply, 2000))
    return "\n".join(lines)


def _send_dm(bridge: Bridge, text: str) -> None:
    slack_cfg = bridge.config.get("slack") or {}
    if not slack_cfg.get("deliver_to_draft_dm", True):
        return
    draft_dm = str(slack_cfg.get("draft_dm_channel_id") or "")
    if draft_dm:
        bridge.composio.send_slack_message(draft_dm, text)


def _child_agent_still_active(agents: list[dict[str, Any]]) -> bool:
    for agent in agents:
        if not agent.get("alive"):
            continue
        state = str(agent.get("state") or "").lower()
        if agent.get("id") == "orchestrator":
            if state in WORKING_AGENT_STATES:
                return True
            continue
        # Any live worker that has not yet reported a state or is still working/blocked holds delivery.
        if not state or state in WORKING_AGENT_STATES or state in BLOCKED_AGENT_STATES:
            return True
    return False


def resolve_starting_chats_once(bridge: Bridge, now_unix_secs: float | None = None) -> int:
    starting = bridge.store.list_starting_threads()
    if not starting:
        return 0

    now = time.time() if now_unix_secs is None else now_unix_secs
    timeout_secs = max(30, int(bridge.config["swarm"]["start_timeout_secs"]))
    resolved = 0

    for row in starting:
        item_key = row["item_key"]
        start_id = row["swarm_start_id"]
        age_secs = max(0.0, now - float(row.get("created_unix_secs") or 0))

        try:
            res = bridge.swarm.poll_start(start_id)
        except Exception as exc:
            fails = bridge.record_failure(f"start:{item_key}")
            LOG.warning("poll_start failed (%d/%d) for %s: %s", fails, MAX_START_POLL_FAILURES, start_id, exc)
            if fails >= MAX_START_POLL_FAILURES or age_secs > timeout_secs:
                bridge.store.mark_thread_status(item_key, "start_failed")
                bridge.clear_failure(f"start:{item_key}")
            continue

        bridge.clear_failure(f"start:{item_key}")
        done = res.get("done")
        if isinstance(done, dict):
            if done.get("state") == "completed" and done.get("session"):
                bridge.store.attach_started_session(
                    item_key,
                    str(done["session"]),
                    str(done.get("workspace") or bridge.project_cwd()),
                )
                resolved += 1
            else:
                LOG.warning("swarm chat start failed for %s: %s", item_key, done)
                bridge.store.mark_thread_status(item_key, "start_failed")
            continue

        if not res.get("running") and age_secs > timeout_secs:
            LOG.warning("swarm chat start timed out for %s after %.0fs", item_key, age_secs)
            bridge.store.mark_thread_status(item_key, "start_failed")

    return resolved


def _handle_waiting_chair(bridge: Bridge, row: dict[str, Any], session_id: str) -> int:
    if row.get("waiting_notified"):
        return 0

    item_key = row["item_key"]
    try:
        reply = bridge.swarm.last_assistant_text(session_id)
        _send_dm(bridge, build_waiting_message(row, reply))
        bridge.store.mark_waiting_notified(item_key)
        bridge.clear_failure(f"wait:{item_key}")
        return 1
    except Exception as exc:
        fails = bridge.record_failure(f"wait:{item_key}")
        LOG.warning("waiting notice failed (%d/%d) for %s: %s", fails, MAX_DELIVERY_ATTEMPTS, session_id, exc)
        if fails >= MAX_DELIVERY_ATTEMPTS:
            bridge.store.mark_waiting_notified(item_key)
            bridge.clear_failure(f"wait:{item_key}")
        return 0


def _deliver_finished_chair(
    bridge: Bridge,
    row: dict[str, Any],
    session_id: str,
    chair_state: str,
    chair_alive: bool,
    age_secs: float,
) -> int:
    item_key = row["item_key"]
    try:
        reply = bridge.swarm.last_assistant_text(session_id)
        if not reply and chair_state == "error":
            reply = "The Swarm chair ended in an error state. Open the chat in Swarm to inspect logs."

        if not reply:
            if chair_alive and age_secs < EMPTY_REPLY_GRACE_SECS:
                return 0
            bridge.store.mark_thread_status(item_key, "ended_empty")
            return 0

        skip_re = rf"^\s*{re.escape(SKIP_MARKER)}\b"
        if row["source"] == SOURCE_SLACK_MENTION and re.search(skip_re, reply, re.IGNORECASE | re.MULTILINE):
            bridge.store.mark_thread_status(item_key, "skipped")
            return 0

        draft_pr_url = extract_draft_pr_url(reply, bridge.repo())
        _send_dm(bridge, build_delivery_message(row, reply, draft_pr_url))
        bridge.store.mark_thread_status(item_key, "replied", draft_pr_url=draft_pr_url)
        bridge.clear_failure(f"deliver:{item_key}")
        return 1
    except Exception as exc:
        fails = bridge.record_failure(f"deliver:{item_key}")
        LOG.warning("completion delivery failed (%d/%d) for %s: %s", fails, MAX_DELIVERY_ATTEMPTS, session_id, exc)
        if fails >= MAX_DELIVERY_ATTEMPTS:
            bridge.store.mark_thread_status(item_key, "delivery_failed")
            bridge.clear_failure(f"deliver:{item_key}")
        return 0


def poll_completions_once(bridge: Bridge, now_unix_secs: float | None = None) -> int:
    bridge.reload_config_if_changed()
    resolve_starting_chats_once(bridge, now_unix_secs=now_unix_secs)

    active = bridge.store.list_active_threads()
    if not active:
        return 0

    try:
        snapshot = bridge.swarm.get_snapshot()
    except Exception as exc:
        LOG.warning("swarm snapshot failed: %s", exc)
        return 0

    agents_by_session = snapshot.get("agents") or {}
    now = time.time() if now_unix_secs is None else now_unix_secs
    delivered = 0

    for row in active:
        session_id = row["swarm_session_id"]
        age_secs = max(0.0, now - float(row.get("created_unix_secs") or 0))
        agents = agents_by_session.get(session_id) or []
        chair = next((a for a in agents if a.get("id") == "orchestrator"), None)

        if chair is None:
            if age_secs > MISSING_SESSION_GRACE_SECS:
                bridge.store.mark_thread_status(row["item_key"], "missing")
            continue

        if _child_agent_still_active(agents):
            continue

        chair_state = str(chair.get("state") or "").lower()
        chair_alive = bool(chair.get("alive"))
        if chair_state in BLOCKED_AGENT_STATES and chair_alive:
            delivered += _handle_waiting_chair(bridge, row, session_id)
            continue

        if chair_alive and chair_state not in FINISHED_AGENT_STATES:
            continue

        delivered += _deliver_finished_chair(bridge, row, session_id, chair_state, chair_alive, age_secs)

    return delivered
