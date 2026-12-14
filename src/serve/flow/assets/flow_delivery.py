"""Completion watcher and Slack delivery helpers for the Swarm Flow bridge."""

from __future__ import annotations

import json
import logging
import re
import time
from typing import TYPE_CHECKING, Any

from flow_clients import (
    BLOCKED_AGENT_STATES,
    FINISHED_AGENT_STATES,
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
from flow_monitor import (
    monitor_channels,
    monitor_private_meta_key,
    monitor_reply_in_thread,
    parse_monitor_item_key,
)

if TYPE_CHECKING:
    from bridge import Bridge

SECTION_VERDICT = "Verdict"
SECTION_SUMMARY = "Summary"
SECTION_DRAFT_COMMENTS = "Draft Review Comments"
SECTION_DRAFT_REPLY = "Draft Reply"
SECTION_DRAFT_PR = "Draft PR"
SECTION_THREAD_REPLY = "Thread Reply"
SECTION_VERIFICATION = "Verification"

RCA_ONLY_MARKER = "ACTION: RCA_ONLY"
RCA_AND_DRAFT_PR_MARKER = "ACTION: RCA_AND_DRAFT_PR"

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


def _has_action_marker(reply: str, marker: str) -> bool:
    pat = rf"^\s*{re.escape(marker)}\b"
    return bool(re.search(pat, reply, re.IGNORECASE | re.MULTILINE))


def _monitor_rca_action(reply: str) -> str | None:
    """Only a single first-line RCA action can authorize public delivery."""
    first, _, rest = reply.strip().partition("\n")
    action = first.strip().upper()
    if action not in {RCA_ONLY_MARKER, RCA_AND_DRAFT_PR_MARKER}:
        return None
    # Reject another action line or an inline marker, not prose like "Next action: retry".
    if re.search(r"(?im)^[^\w\n]*ACTION\s*:|\bACTION\s*:\s*(?:NEEDS_INPUT|SKIP|RCA_\w+)\b", rest):
        return None
    return action


def _monitor_section(reply: str, heading: str, max_chars: int) -> str:
    # Only an explicit section can start public content. Even indented headings end it.
    start = re.compile(rf"##\s*{re.escape(heading)}\s*", re.IGNORECASE)
    lines = iter(reply.splitlines())
    for line in lines:
        if start.fullmatch(line):
            break

    body = []
    for line in lines:
        if re.match(r"\s*#(?:#|\s|$)", line):
            break
        body.append(line)
    return truncate_text("\n".join(body).strip(), max_chars)


def _extract_reply_draft_pr_url(
    source: str, reply: str, repo: str, source_url: str | None
) -> str | None:
    if source == SOURCE_SLACK_MONITOR:
        if _monitor_rca_action(reply) != RCA_AND_DRAFT_PR_MARKER:
            return None
        search_text = _monitor_section(reply, SECTION_DRAFT_PR, max_chars=800)
    else:
        search_text = extract_section(reply, SECTION_DRAFT_PR, max_chars=800) or reply

    candidate = extract_draft_pr_url(search_text, repo)
    return candidate if candidate and candidate != source_url else None


def _monitor_thread_target(bridge: Bridge, row: dict[str, Any]) -> tuple[str, str] | None:
    """Fail-closed allowlist check for public monitoring-channel thread replies."""
    if row.get("source") != SOURCE_SLACK_MONITOR:
        return None

    item_key = row["item_key"]
    for key in (item_key, row["swarm_session_id"]):
        if bridge.store.get_meta(monitor_private_meta_key(key)) == "1":
            return None

    mon_cfg = bridge.config.get("monitor") or {}
    if not mon_cfg.get("enabled") or not monitor_reply_in_thread(mon_cfg):
        return None

    parsed = parse_monitor_item_key(item_key)
    if not parsed:
        return None

    channel, _ = parsed
    return parsed if channel in monitor_channels(mon_cfg) else None


def _digest_tag(digest: str) -> str:
    return f"`{digest[:8]}`"


def build_monitor_thread_message(
    reply: str, draft_pr_url: str | None, digest: str
) -> str | None:
    """Build a public RCA thread post only when explicit RCA action and Thread Reply exist."""
    if _monitor_rca_action(reply) is None:
        return None

    body = _monitor_section(reply, SECTION_THREAD_REPLY, max_chars=2800)
    if not body:
        return None

    lines = [f"{REPLY_PREFIX} *RCA Findings* {_digest_tag(digest)}", "", body]
    if draft_pr_url and draft_pr_url not in body:
        lines.append(f"\n*Draft PR:* {draft_pr_url}")
    return "\n".join(lines)


def _post_or_confirm_monitor_reply(
    bridge: Bridge, item_key: str, target: tuple[str, str], message: str, digest: str
) -> bool:
    channel, thread_ts = target
    key = f"monitor_post:{item_key}:{digest}"
    pending = bridge.store.get_meta(key)
    state = json.loads(pending) if pending is not None else {"attempts": 0}

    # The completion watcher is the single writer. Reserve the send before calling
    # Slack. Each subsequent attempt reads one page, never resends, even after restart.
    if state["attempts"] < MAX_DELIVERY_ATTEMPTS:
        state["attempts"] += 1
        bridge.store.set_meta(key, json.dumps(state))
        try:
            if pending is None:
                bridge.composio.send_slack_message(channel, message, thread_ts=thread_ts)
                return True

            page, cursor = bridge.composio.fetch_slack_thread_page(
                channel, thread_ts, cursor=state.get("cursor")
            )
        except Exception:
            LOG.exception("monitor post unconfirmed for %s (attempt %d)", item_key, state["attempts"])
        else:
            tag = _digest_tag(digest)
            for msg in page:
                text = msg.get("text")
                if isinstance(text, str) and REPLY_PREFIX in text and tag in text:
                    return True

            if cursor != state.get("cursor"):
                state["cursor"] = cursor
                bridge.store.set_meta(key, json.dumps(state))

    if state["attempts"] >= MAX_DELIVERY_ATTEMPTS:
        LOG.error("monitor post for %s needs manual review; not sending again", item_key)
        bridge.store.mark_thread_status(item_key, "delivery_failed")
    return False


def _send_dm(bridge: Bridge, text: str) -> bool:
    slack_cfg = bridge.config.get("slack") or {}
    if not slack_cfg.get("deliver_to_draft_dm", True):
        return False
    draft_dm = str(slack_cfg.get("draft_dm_channel_id") or "").strip()
    if not draft_dm or not draft_dm.startswith("D"):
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
    fail_key = f"deliver:{item_key}"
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

        if row["source"] in {SOURCE_SLACK_MENTION, SOURCE_SLACK_MONITOR} and _has_action_marker(
            reply, SKIP_MARKER
        ):
            bridge.store.mark_thread_status(item_key, "skipped", last_delivered_hash=digest)
            return 0

        draft_pr_url: str | None = None
        if row["source"] != SOURCE_GITHUB_PR:
            draft_pr_url = _extract_reply_draft_pr_url(
                row["source"], reply, bridge.repo(), row.get("source_url")
            )

        thread_target = (
            _monitor_thread_target(bridge, row) if chair_state == "done" else None
        )
        thread_msg = (
            build_monitor_thread_message(reply, draft_pr_url, digest=digest)
            if thread_target is not None
            else None
        )

        if thread_target is not None and thread_msg is not None:
            sent = _post_or_confirm_monitor_reply(bridge, item_key, thread_target, thread_msg, digest)
            if not sent:
                return 0
        else:
            sent = _send_dm(bridge, build_delivery_message(row, reply, draft_pr_url))

        final_status = "replied" if sent else "done"
        bridge.store.mark_thread_status(
            item_key, final_status, draft_pr_url=draft_pr_url, last_delivered_hash=digest
        )
        bridge.clear_failure(fail_key)
        return 1
    except Exception:
        fails = bridge.record_failure(fail_key)
        LOG.exception("completion delivery failed (%d/%d) for %s", fails, MAX_DELIVERY_ATTEMPTS, session_id)
        if fails >= MAX_DELIVERY_ATTEMPTS:
            bridge.store.mark_thread_status(item_key, "delivery_failed")
            bridge.clear_failure(fail_key)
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
