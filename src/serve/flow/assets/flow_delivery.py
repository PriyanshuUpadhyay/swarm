"""Completion watcher and Slack self-DM delivery helpers for the Swarm Flow bridge."""

from __future__ import annotations

import logging
import re
import time
from typing import TYPE_CHECKING, Any

from flow_clients import (
    BLOCKED_AGENT_STATES,
    FINISHED_AGENT_STATES,
    NEEDS_INPUT_MARKER,
    REPLY_PREFIX,
    SKIP_MARKER,
    SOURCE_GITHUB_PR,
    SOURCE_SLACK_MENTION,
    SOURCE_SLACK_MONITOR,
    WORKING_AGENT_STATES,
    chair_of,
    extract_draft_pr_url,
    extract_section,
    reply_hash,
    short_workspace_label,
    truncate_text,
)
from flow_lead import pump_lead_queue_once
from flow_monitor import parse_monitor_item_key

if TYPE_CHECKING:
    from bridge import Bridge

SECTION_VERDICT = "Verdict"
SECTION_SUMMARY = "Summary"
SECTION_DRAFT_COMMENTS = "Draft Review Comments"
SECTION_DRAFT_REPLY = "Draft Reply"
SECTION_DRAFT_PR = "Draft PR"
SECTION_THREAD_REPLY = "Thread Reply"
SECTION_VERIFICATION = "Verification"

EMPTY_REPLY_GRACE_SECS = 120
MISSING_SESSION_GRACE_SECS = 180
MAX_START_POLL_FAILURES = 5
MAX_DELIVERY_ATTEMPTS = 5

LOG = logging.getLogger("flow-composio-bridge")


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


def _is_needs_input(reply: str) -> bool:
    pat = rf"^\s*{re.escape(NEEDS_INPUT_MARKER)}\b"
    return bool(re.search(pat, reply, re.IGNORECASE | re.MULTILINE))


def _extract_reply_draft_pr_url(reply: str, repo: str, source_url: str | None) -> str | None:
    if not repo:
        return None
    has_draft_section = bool(re.search(rf"(?im)^##\s*{re.escape(SECTION_DRAFT_PR)}\s*$", reply))
    if has_draft_section:
        section = extract_section(reply, SECTION_DRAFT_PR, max_chars=800) or ""
        candidate = extract_draft_pr_url(section, repo)
    else:
        candidate = extract_draft_pr_url(reply, repo)
    if candidate and candidate != source_url:
        return candidate
    return None


def _monitor_thread_target(bridge: Bridge, row: dict[str, Any]) -> tuple[str, str] | None:
    """Fail-closed allowlist check for public monitoring-channel thread replies."""
    if row.get("source") != SOURCE_SLACK_MONITOR:
        return None
    mon_cfg = bridge.config.get("monitor") or {}
    if not mon_cfg.get("enabled") or not mon_cfg.get("reply_in_thread", True):
        return None
    parsed = parse_monitor_item_key(str(row.get("item_key") or ""))
    if not parsed:
        return None
    channel, thread_ts = parsed
    allowed = {str(ch).strip() for ch in (mon_cfg.get("channel_ids") or []) if str(ch).strip()}
    if channel not in allowed:
        return None
    return channel, thread_ts


def build_monitor_thread_message(
    row: dict[str, Any], reply: str, draft_pr_url: str | None
) -> str:
    body = extract_section(reply, SECTION_THREAD_REPLY, max_chars=2800)
    if not body:
        body = extract_section(reply, SECTION_SUMMARY, max_chars=2400) or truncate_text(reply, 2400)

    lines = [f"{REPLY_PREFIX} *RCA Findings*", "", body]
    if draft_pr_url and draft_pr_url not in body:
        lines.append(f"\n*Draft PR:* {draft_pr_url}")
    return "\n".join(lines)


def _send_dm(bridge: Bridge, text: str) -> bool:
    slack_cfg = bridge.config.get("slack") or {}
    if not slack_cfg.get("deliver_to_draft_dm", True):
        return False
    draft_dm = str(slack_cfg.get("draft_dm_channel_id") or "")
    if not draft_dm:
        return False
    bridge.composio.send_slack_message(draft_dm, text)
    return True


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
        except Exception:
            fails = bridge.record_failure(f"start:{item_key}")
            LOG.exception("poll_start failed (%d/%d) for %s", fails, MAX_START_POLL_FAILURES, start_id)
            if fails >= MAX_START_POLL_FAILURES or age_secs > timeout_secs:
                bridge.store.mark_thread_status(item_key, "start_failed")
                bridge.clear_failure(f"start:{item_key}")
            continue

        bridge.clear_failure(f"start:{item_key}")
        done = res.get("done")
        if isinstance(done, dict):
            if done.get("state") == "completed" and done.get("session") and not done.get("sendError"):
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
    except Exception:
        fails = bridge.record_failure(f"wait:{item_key}")
        LOG.exception("waiting notice failed (%d/%d) for %s", fails, MAX_DELIVERY_ATTEMPTS, session_id)
        if fails >= MAX_DELIVERY_ATTEMPTS:
            bridge.store.mark_waiting_notified(item_key)
            bridge.clear_failure(f"wait:{item_key}")
        return 0


def _deliver_finished_chair(
    bridge: Bridge,
    row: dict[str, Any],
    session_id: str,
    chair_state: str,
    age_secs: float,
) -> int:
    item_key = row["item_key"]
    try:
        reply = bridge.swarm.last_assistant_text(session_id)
        # A resumed chair can still show its previous stopped or error state.
        in_grace = age_secs < EMPTY_REPLY_GRACE_SECS
        if not reply and chair_state == "error" and not in_grace:
            reply = "The Swarm chair ended in an error state. Open the chat in Swarm to inspect logs."

        digest = reply_hash(reply)
        if not digest or digest == row.get("last_delivered_hash"):
            if not in_grace:
                bridge.store.mark_thread_status(item_key, "ended_empty")
            return 0

        skip_re = rf"^\s*{re.escape(SKIP_MARKER)}\b"
        if row["source"] in {SOURCE_SLACK_MENTION, SOURCE_SLACK_MONITOR} and re.search(
            skip_re, reply, re.IGNORECASE | re.MULTILINE
        ):
            bridge.store.mark_thread_status(item_key, "skipped", last_delivered_hash=digest)
            return 0

        draft_pr_url: str | None = None
        if row["source"] != SOURCE_GITHUB_PR:
            draft_pr_url = _extract_reply_draft_pr_url(reply, bridge.repo(), row.get("source_url"))

        thread_target = (
            None
            if chair_state == "error" or _is_needs_input(reply)
            else _monitor_thread_target(bridge, row)
        )
        if thread_target is not None:
            channel, thread_ts = thread_target
            bridge.composio.send_slack_message(
                channel,
                build_monitor_thread_message(row, reply, draft_pr_url),
                thread_ts=thread_ts,
            )
            sent = True
        else:
            sent = _send_dm(bridge, build_delivery_message(row, reply, draft_pr_url))
        final_status = "replied" if sent else "done"
        bridge.store.mark_thread_status(
            item_key, final_status, draft_pr_url=draft_pr_url, last_delivered_hash=digest
        )
        bridge.clear_failure(f"deliver:{item_key}")
        return 1
    except Exception:
        fails = bridge.record_failure(f"deliver:{item_key}")
        LOG.exception("completion delivery failed (%d/%d) for %s", fails, MAX_DELIVERY_ATTEMPTS, session_id)
        if fails >= MAX_DELIVERY_ATTEMPTS:
            bridge.store.mark_thread_status(item_key, "delivery_failed")
            bridge.clear_failure(f"deliver:{item_key}")
        return 0


def poll_completions_once(bridge: Bridge, now_unix_secs: float | None = None) -> int:
    bridge.reload_config_if_changed()
    pump_lead_queue_once(bridge, now_unix_secs=now_unix_secs)
    resolve_starting_chats_once(bridge, now_unix_secs=now_unix_secs)

    active = bridge.store.list_active_threads()
    if not active:
        return 0

    try:
        snapshot = bridge.swarm.get_snapshot()
    except Exception:
        LOG.exception("swarm snapshot failed")
        return 0

    agents_by_session = snapshot.get("agents") or {}
    now = time.time() if now_unix_secs is None else now_unix_secs
    delivered = 0

    for row in active:
        session_id = row["swarm_session_id"]
        age_secs = max(0.0, now - float(row.get("created_unix_secs") or 0))
        agents = agents_by_session.get(session_id) or []
        chair, chair_alive, chair_state = chair_of(agents)

        if chair is None:
            if age_secs > MISSING_SESSION_GRACE_SECS:
                bridge.store.mark_thread_status(row["item_key"], "missing")
            continue

        if _child_agent_still_active(agents):
            if row.get("status") == "waiting" and chair_state in WORKING_AGENT_STATES:
                bridge.store.clear_waiting(row["item_key"])
            continue

        if chair_state in BLOCKED_AGENT_STATES and chair_alive:
            delivered += _handle_waiting_chair(bridge, row, session_id)
            continue

        if row.get("status") == "waiting" and chair_alive:
            bridge.store.clear_waiting(row["item_key"])

        if chair_alive and chair_state not in FINISHED_AGENT_STATES:
            continue

        delivered += _deliver_finished_chair(bridge, row, session_id, chair_state, age_secs)

    return delivered
