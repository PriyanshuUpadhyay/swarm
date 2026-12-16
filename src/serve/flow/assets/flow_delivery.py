"""Completion watcher and Slack delivery helpers for the Swarm Flow bridge."""

from __future__ import annotations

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
    draft_dm_channel,
    extract_draft_pr_url,
    extract_section,
    fresh_config,
    reply_hash,
    short_workspace_label,
    slack_permalink,
    truncate_text,
)
from flow_rules import pump_dispatch_queue_once
from flow_monitor import (
    monitor_channels,
    monitor_item_key,
    monitor_reply_in_thread,
    parse_monitor_item_key,
)

from flow_monitor_posts import MonitorPost, needs_review, post_key, private_keys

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
    """Unlike extract_section, never search private text for a public heading."""
    lines = iter(reply.strip().splitlines()[1:])  # The caller checked the action line.
    first = next((line.rstrip() for line in lines if line.strip()), "")
    if first != f"## {SECTION_THREAD_REPLY}":
        return ""

    section = SECTION_THREAD_REPLY
    body = []
    for line in lines:
        if re.match(r"\s*(?:```|~~~)", line):
            return ""
        if re.match(r"\s*#(?:#|\s|$)", line):
            if section == heading or line.rstrip() != f"## {SECTION_DRAFT_PR}":
                break
            section = SECTION_DRAFT_PR
        elif section == heading:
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
        search_text = reply

    candidate = extract_draft_pr_url(search_text, repo)
    return candidate if candidate and candidate != source_url else None


def _monitor_thread_target(
    bridge: Bridge, row: dict[str, Any], *, confirming: bool = False
) -> tuple[str, str] | None:
    item_key = row["item_key"]
    parsed = parse_monitor_item_key(item_key)
    if not parsed or item_key != monitor_item_key(bridge, *parsed):
        return None

    if bridge.store.event_disposition(item_key) != "rule_spawned":
        return None

    cfg = fresh_config(bridge)
    if row.get("delivery_scope") != bridge.delivery_scope(cfg):
        return None
    monitor = cfg.get("monitor") or {}
    if monitor.get("enabled") is not True or parsed[0] not in monitor_channels(monitor):
        return None
    workspace = str((cfg.get("slack") or {}).get("workspace_url") or "")
    if row.get("source_url") != slack_permalink(workspace, *parsed):
        return None

    if not confirming:
        if not monitor_reply_in_thread(monitor):
            return None
        for key in private_keys(item_key, row["swarm_session_id"]):
            if bridge.store.get_meta(key) is not None:
                return None
    return parsed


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


def _deliver_fail_key(item_key: str) -> str:
    return f"deliver:{item_key}"


def _record_monitor_reply(bridge: Bridge, item_key: str, state: MonitorPost) -> int:
    state.finish(bridge.store, item_key, confirmed=True)
    bridge.clear_failure(_deliver_fail_key(item_key))
    return 1


def _post_monitor_reply(
    bridge: Bridge, item_key: str, target: tuple[str, str], message: str, state: MonitorPost
) -> int:
    # Once reserved, an interrupted send is eligible only for read-back.
    if not state.reserve(bridge.store, item_key):
        return 0
    try:
        channel, thread_ts = target
        bridge.composio.send_slack_message(channel, message, thread_ts=thread_ts)
    except Exception:
        LOG.exception("monitor post unconfirmed for %s", item_key)
        return 0
    return _record_monitor_reply(bridge, item_key, state)


def _confirm_monitor_reply(bridge: Bridge, row: dict[str, Any], pending: str) -> int:
    item_key = row["item_key"]
    try:
        state = MonitorPost.decode(pending)
    except (TypeError, ValueError, RecursionError):
        LOG.exception("unknown monitor reservation for %s needs manual review", item_key)
        state = MonitorPost("unknown", None, row["swarm_session_id"], row["monitor_turn"])
        state.finish(bridge.store, item_key, confirmed=False)
        return 0

    if row["source"] != SOURCE_SLACK_MONITOR or state.session_id != row["swarm_session_id"]:
        LOG.error("superseded or unowned monitor post for %s needs manual review", item_key)
        state.finish(bridge.store, item_key, confirmed=False)
        return 0
    if type(state.attempts) is not int or state.attempts < 1:
        state.attempts = MAX_DELIVERY_ATTEMPTS
    if state.attempts < MAX_DELIVERY_ATTEMPTS:
        state.attempts += 1
        state.save(bridge.store, item_key)
        try:
            target = _monitor_thread_target(bridge, row, confirming=True)
            if target:
                page, cursor = bridge.composio.fetch_slack_thread_page(*target, cursor=state.cursor)
                tag = _digest_tag(state.digest)
                for msg in page:
                    text = msg.get("text")
                    if isinstance(text, str) and REPLY_PREFIX in text and tag in text:
                        return _record_monitor_reply(bridge, item_key, state)

                if cursor != state.cursor:
                    state.cursor = cursor
                    state.save(bridge.store, item_key)
            else:
                state.attempts = MAX_DELIVERY_ATTEMPTS
        except Exception:
            LOG.exception("monitor post unconfirmed for %s (attempt %d)", item_key, state.attempts)

    if state.attempts >= MAX_DELIVERY_ATTEMPTS:
        LOG.error("monitor post for %s needs manual review; not sending again", item_key)
        state.finish(bridge.store, item_key, confirmed=False)
    return 0


def _send_dm(bridge: Bridge, row: dict[str, Any], text: str) -> bool:
    cfg = fresh_config(bridge)
    slack = cfg.get("slack") or {}
    if not slack.get("deliver_to_draft_dm", True) or row.get("delivery_scope") != bridge.delivery_scope(cfg):
        return False
    draft_dm = draft_dm_channel(slack)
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
        fail_key = f"start:{start_id}"
        age_secs = max(0.0, now - float(row.get("created_unix_secs") or 0))

        try:
            res = bridge.swarm.poll_start(start_id)
        except Exception:
            fails = bridge.record_failure(fail_key)
            LOG.exception("poll_start failed (%d/%d) for %s", fails, MAX_START_POLL_FAILURES, start_id)
            if fails >= MAX_START_POLL_FAILURES or age_secs > timeout_secs:
                bridge.store.hold_unconfirmed_start(row, int(now))
                bridge.clear_failure(fail_key)
            continue

        bridge.clear_failure(fail_key)
        done = res.get("done")

        if isinstance(done, dict):
            if done.get("state") == "completed" and done.get("session") and not done.get("sendError"):
                workspace = str(done.get("workspace") or bridge.project_cwd())
                session = str(done["session"])
                if done.get("sendUnconfirmed") is True:
                    LOG.warning("Prompt for %s unconfirmed. Check session %s before retrying.", item_key, session)
                    bridge.store.hold_unconfirmed_start(row, int(now), session=session, workspace=workspace)
                elif bridge.store.resolve_start(item_key, start_id, "open", session, workspace):
                    resolved += 1
            elif done.get("session") or done.get("state") == "completed":
                # A chat can exist even if the initial prompt failed to send.
                bridge.store.hold_unconfirmed_start(row, int(now))
            else:
                LOG.warning("swarm chat start failed for %s: %s", item_key, done)
                bridge.store.resolve_start(item_key, start_id, "start_failed")
            continue

        if not res.get("running") and age_secs > timeout_secs:
            LOG.warning("swarm chat start timed out for %s after %.0fs", item_key, age_secs)
            bridge.store.hold_unconfirmed_start(row, int(now))

    return resolved


def _handle_waiting_chair(bridge: Bridge, row: dict[str, Any], session_id: str) -> int:
    if row.get("waiting_notified"):
        return 0

    item_key = row["item_key"]
    try:
        reply = bridge.swarm.last_assistant_text(session_id)
        if needs_review(bridge.store, item_key, reply_hash(reply)):
            return 0

        _send_dm(bridge, row, build_waiting_message(row, reply))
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
    fail_key = _deliver_fail_key(item_key)
    try:
        reply = bridge.swarm.last_assistant_text(session_id)
        # A resumed chair can still show its previous stopped or error state.
        in_grace = age_secs < EMPTY_REPLY_GRACE_SECS
        if not reply and chair_state == "error" and not in_grace:
            reply = "The Swarm chair ended in an error state. Open the chat in Swarm to inspect logs."

        digest = reply_hash(reply)
        if not digest or digest == row.get("last_delivered_hash") or needs_review(bridge.store, item_key, digest):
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

        if row["source"] == SOURCE_SLACK_MONITOR and chair_state == "done":
            message = build_monitor_thread_message(reply, draft_pr_url, digest=digest)
            if message:
                target = _monitor_thread_target(bridge, row)
                if target:
                    # The first line contains the per-answer tracking tag, not RCA content.
                    state = MonitorPost(
                        digest, draft_pr_url, session_id, row["monitor_turn"],
                        public_digest=reply_hash(message.partition("\n")[2]),
                    )
                    return _post_monitor_reply(bridge, item_key, target, message, state)

        sent = _send_dm(bridge, row, build_delivery_message(row, reply, draft_pr_url))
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
    # A delivery for the old turn must finish before a follow-up can reopen the chat.
    with bridge.dispatch_lock:
        delivered = _settle_completions(bridge, now_unix_secs)

    pump_dispatch_queue_once(bridge, now_unix_secs=now_unix_secs)
    return delivered


def _settle_completions(bridge: Bridge, now_unix_secs: float | None) -> int:
    bridge.reload_config_if_changed()
    resolve_starting_chats_once(bridge, now_unix_secs=now_unix_secs)

    # Resolve earlier writes before inspecting a new reply, session state or route.
    active = []
    delivered = 0
    for row in bridge.store.list_active_threads():
        pending = bridge.store.get_meta(post_key(row["item_key"]))
        if pending is not None:
            delivered += _confirm_monitor_reply(bridge, row, pending)
            continue
        active.append(row)
    if not active:
        return delivered

    try:
        snapshot = bridge.swarm.get_snapshot()
    except Exception:
        LOG.exception("swarm snapshot failed")
        return delivered

    agents_by_session = snapshot.get("agents") or {}
    now = time.time() if now_unix_secs is None else now_unix_secs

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
