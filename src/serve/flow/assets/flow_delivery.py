"""Completion watcher and Slack self-DM delivery helpers for the Swarm Flow bridge."""

from __future__ import annotations

import logging
import re
import time
from typing import Any

from flow_clients import (
    extract_draft_pr_url,
    extract_section,
    short_workspace_label,
)

REPLY_PREFIX = "[Flow]"
WORKING_AGENT_STATES = frozenset({"working", "starting", "running", "thinking"})
FINISHED_AGENT_STATES = frozenset({"done", "idle", "ended", "stopped", "exited"})
EMPTY_REPLY_GRACE_SECS = 120
MISSING_SESSION_GRACE_SECS = 180

LOG = logging.getLogger("flow-composio-bridge")


def build_waiting_message(row: dict[str, Any], reply: str) -> str:
    title = str(row.get("chat_title") or row["item_key"])[:120]
    wt = short_workspace_label(row.get("swarm_workspace"))
    lines = [f"{REPLY_PREFIX} *Needs your input in Swarm:* {title}"]
    if wt:
        lines.append(f"Swarm chat: `{wt}` (`{str(row.get('swarm_session_id') or '')[:8]}`)")
    if row.get("source_url"):
        lines.append(f"Source: {row['source_url']}")
    if reply:
        lines.append("\n" + reply[:1200])
    return "\n".join(lines)


def build_delivery_message(
    row: dict[str, Any], reply: str, draft_pr_url: str | None
) -> str:
    title = str(row.get("chat_title") or row["item_key"])[:120]
    wt = short_workspace_label(row.get("swarm_workspace"))
    sid = str(row.get("swarm_session_id") or "")[:8]
    lines = [f"{REPLY_PREFIX} *{title}*"]
    if wt:
        lines.append(f"Swarm chat: `{wt}` (`{sid}`)")
    if row.get("source_url"):
        lines.append(f"Source: {row['source_url']}")
    if draft_pr_url:
        lines.append(f"Draft PR: {draft_pr_url}")

    if row["source"] == "github_pr":
        verdict = extract_section(reply, "Verdict", max_chars=400)
        summary = extract_section(reply, "Summary", max_chars=1200)
        comments = extract_section(reply, "Draft Review Comments", max_chars=1600)
        if verdict:
            lines.append(f"\n*Verdict:* {verdict}")
        if summary:
            lines.append(f"\n*Summary:*\n{summary}")
        if comments:
            lines.append(f"\n*Draft Review Comments:*\n{comments}")
        if not (verdict or summary or comments):
            lines.append("\n" + reply[:2400])
        return "\n".join(lines)

    summary = extract_section(reply, "Summary", max_chars=1000)
    draft_reply = extract_section(reply, "Draft Reply", max_chars=1400)
    verification = extract_section(reply, "Verification", max_chars=600)
    if summary:
        lines.append(f"\n*Summary:*\n{summary}")
    if draft_reply:
        lines.append(f"\n*Draft Reply:*\n{draft_reply}")
    if verification:
        lines.append(f"\n*Verification:*\n{verification}")
    if not (summary or draft_reply):
        lines.append("\n" + reply[:2000])
    return "\n".join(lines)


def resolve_starting_chats_once(bridge: Any, now_unix_secs: float | None = None) -> int:
    starting = bridge.store.list_starting_threads()
    if not starting:
        return 0
    now = time.time() if now_unix_secs is None else now_unix_secs
    timeout_secs = max(30, int((bridge.config.get("swarm") or {}).get("start_timeout_secs", 90)))
    resolved = 0
    for row in starting:
        start_id = str(row.get("swarm_start_id") or "")
        age_secs = max(0.0, now - float(row.get("created_unix_secs") or 0))
        try:
            res = bridge.swarm.poll_start(start_id)
        except Exception as exc:
            LOG.warning("poll_start failed for %s: %s", start_id, exc)
            continue
        done = res.get("done")
        if isinstance(done, dict):
            if done.get("state") == "completed" and done.get("session"):
                bridge.store.attach_started_session(
                    row["item_key"],
                    str(done["session"]),
                    str(done.get("workspace") or bridge._project_cwd()),
                )
                resolved += 1
            else:
                bridge.store.mark_thread_status(row["item_key"], "start_failed")
            continue
        if not res.get("running") and age_secs > timeout_secs:
            bridge.store.mark_thread_status(row["item_key"], "start_failed")
    return resolved


def poll_completions_once(bridge: Any, now_unix_secs: float | None = None) -> int:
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
    slack_cfg = bridge.config.get("slack") or {}
    deliver_dm = bool(slack_cfg.get("deliver_to_draft_dm", True))
    draft_dm = str(slack_cfg.get("draft_dm_channel_id") or "")
    repo = bridge._repo()
    now = time.time() if now_unix_secs is None else now_unix_secs
    delivered = 0

    for row in active:
        session_id = str(row.get("swarm_session_id") or "")
        if not session_id:
            continue
        age_secs = max(0.0, now - float(row.get("created_unix_secs") or 0))
        agents = agents_by_session.get(session_id) or []
        chair = next((a for a in agents if a.get("id") == "orchestrator"), None)
        if chair is None:
            if age_secs > MISSING_SESSION_GRACE_SECS:
                bridge.store.mark_thread_status(row["item_key"], "missing")
            continue
        if any(
            a.get("alive") and str(a.get("state") or "").lower() in WORKING_AGENT_STATES
            for a in agents
        ):
            continue

        chair_state = str(chair.get("state") or "").lower()
        chair_alive = bool(chair.get("alive"))
        if chair_state == "waiting" and chair_alive:
            if not row.get("waiting_notified"):
                try:
                    reply = bridge.swarm.last_assistant_text(session_id)
                    msg = build_waiting_message(row, reply)
                    if deliver_dm and draft_dm:
                        sent_ts = bridge.composio.send_slack_message(draft_dm, msg)
                        if sent_ts:
                            bridge.store.record_outbound_slack(sent_ts, draft_dm, sent_ts)
                    bridge.store.mark_waiting_notified(row["item_key"])
                    delivered += 1
                except Exception as exc:
                    LOG.warning("waiting notice failed for %s: %s", session_id, exc)
            continue

        if chair_alive and chair_state not in FINISHED_AGENT_STATES:
            continue

        try:
            reply = bridge.swarm.last_assistant_text(session_id)
            if not reply:
                if chair_alive and age_secs < EMPTY_REPLY_GRACE_SECS:
                    continue
                bridge.store.mark_thread_status(row["item_key"], "ended_empty")
                continue
            if row["source"] == "slack_mention" and re.search(
                r"^\s*ACTION:\s*SKIP\b", reply, re.IGNORECASE | re.MULTILINE
            ):
                bridge.store.mark_thread_status(row["item_key"], "skipped")
                continue
            draft_pr_url = extract_draft_pr_url(reply, repo)
            summary = build_delivery_message(row, reply, draft_pr_url)
            if deliver_dm and draft_dm:
                sent_ts = bridge.composio.send_slack_message(draft_dm, summary)
                if sent_ts:
                    bridge.store.record_outbound_slack(sent_ts, draft_dm, sent_ts)
            bridge.store.mark_thread_status(row["item_key"], "replied", draft_pr_url=draft_pr_url)
            delivered += 1
        except Exception as exc:
            LOG.warning("completion delivery failed for %s: %s", session_id, exc)
    return delivered
