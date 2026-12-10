"""Persistent Flow Lead chat lifecycle and trigger event queue pump."""

from __future__ import annotations

import logging
import pathlib
import time
from typing import TYPE_CHECKING, Any

from flow_clients import render_template
from flow_delivery import WORKING_AGENT_STATES

if TYPE_CHECKING:
    from bridge import Bridge

LEAD_META_SESSION = "lead_session_id"
LEAD_META_START = "lead_start_id"
LEAD_META_START_AT = "lead_start_at"
MAX_BATCH_EVENTS = 5
MAX_LEAD_FAILURES = 5
BUSY_LEAD_STATES = WORKING_AGENT_STATES | frozenset({"blocked"})

LOG = logging.getLogger("flow-composio-bridge")


def _format_event_batch(events: list[dict[str, Any]]) -> str:
    parts = [
        f"Incoming Flow trigger batch ({len(events)} event(s)). "
        "Inspect active and recent chats with `flow_ctl.py list-chats` and decide whether to skip, follow up, notify-dm, or spawn."
    ]
    for idx, ev in enumerate(events, 1):
        parts.append(
            f"---\n### Trigger {idx}: {ev['source']} (`{ev['item_key']}`)\n{ev['payload']}"
        )
    return "\n\n".join(parts)


def _render_lead_bootstrap(bridge: Bridge, batch_text: str) -> str:
    bridge_dir = str(pathlib.Path(__file__).resolve().parent)
    config_path = str(bridge.config_path or pathlib.Path(bridge_dir) / "config.json")
    prompts_dir = str(
        bridge.config.get("prompts_dir") or pathlib.Path(bridge_dir) / "prompts"
    )

    values = {
        "repo": bridge.repo() or bridge.repo_name(),
        "base_branch": bridge.base_branch(),
        "owner_label": bridge.owner_label(),
        "bridge_dir": bridge_dir,
        "config_path": config_path,
        "prompts_dir": prompts_dir,
        "slack_role": bridge.swarm_role("slack_mention"),
        "linear_role": bridge.swarm_role("linear"),
        "github_role": bridge.swarm_role("github_pr"),
        "initial_triggers": batch_text,
    }
    return render_template(bridge.load_prompt_template("lead.md"), values)


def _resolve_starting_lead(bridge: Bridge, now: float) -> str | None:
    start_id = bridge.store.get_meta(LEAD_META_START)
    if not start_id:
        return None

    started_at = float(bridge.store.get_meta(LEAD_META_START_AT) or now)
    timeout_secs = max(30, int(bridge.config["swarm"]["start_timeout_secs"]))
    try:
        res = bridge.swarm.poll_start(start_id)
    except Exception as exc:
        fails = bridge.record_failure("lead:start")
        LOG.warning("lead poll_start failed (%d/%d): %s", fails, MAX_LEAD_FAILURES, exc)
        if fails >= MAX_LEAD_FAILURES or (now - started_at) > timeout_secs:
            bridge.store.delete_meta(LEAD_META_START)
            bridge.store.delete_meta(LEAD_META_START_AT)
            bridge.clear_failure("lead:start")
        return None

    bridge.clear_failure("lead:start")
    done = res.get("done")
    if isinstance(done, dict):
        bridge.store.delete_meta(LEAD_META_START)
        bridge.store.delete_meta(LEAD_META_START_AT)
        if done.get("state") == "completed" and done.get("session"):
            sid = str(done["session"])
            bridge.store.set_meta(LEAD_META_SESSION, sid)
            return sid
        LOG.warning("lead chat start failed: %s", done)
        return None

    if not res.get("running") and (now - started_at) > timeout_secs:
        LOG.warning("lead chat start timed out after %.0fs", now - started_at)
        bridge.store.delete_meta(LEAD_META_START)
        bridge.store.delete_meta(LEAD_META_START_AT)
    return None


def _lead_chair_status(
    snapshot: dict[str, Any], session_id: str
) -> tuple[bool, bool, str]:
    """Return (session_exists_unarchived, chair_alive, chair_state)."""
    sessions = snapshot.get("sessions") or []
    exists = any(
        isinstance(s, dict) and str(s.get("id") or "") == session_id
        for s in sessions
    )
    agents = (snapshot.get("agents") or {}).get(session_id) or []
    chair = next((a for a in agents if a.get("id") == "orchestrator"), None)
    if not chair:
        return exists, False, ""
    return exists, bool(chair.get("alive")), str(chair.get("state") or "").lower()


def _start_new_lead(
    bridge: Bridge, pending: list[dict[str, Any]], now: float
) -> int:
    batch_text = _format_event_batch(pending)
    prompt = _render_lead_bootstrap(bridge, batch_text)
    role = bridge.swarm_role("slack_mention")

    try:
        start_id = bridge.swarm.begin_chat(
            cwd=bridge.project_cwd(),
            role=role,
            prompt=prompt,
            place={"kind": "here"},
        )
    except Exception as exc:
        LOG.warning("failed starting persistent Flow Lead chat: %s", exc)
        return 0

    bridge.store.set_meta(LEAD_META_START, start_id)
    bridge.store.set_meta(LEAD_META_START_AT, str(int(now)))
    bridge.store.mark_lead_events_status([int(e["id"]) for e in pending], "delivered", int(now))
    LOG.info("started persistent Flow Lead chat (%s) with %d trigger(s)", start_id, len(pending))
    return len(pending)


def pump_lead_queue_once(bridge: Bridge, now_unix_secs: float | None = None) -> int:
    """Deliver queued Flow triggers to the one persistent Flow Lead chat."""
    now = time.time() if now_unix_secs is None else now_unix_secs
    _resolve_starting_lead(bridge, now)
    if bridge.store.get_meta(LEAD_META_START):
        return 0

    pending = bridge.store.list_pending_lead_events(limit=MAX_BATCH_EVENTS)
    if not pending:
        return 0

    lead_sid = bridge.store.get_meta(LEAD_META_SESSION)
    if not lead_sid:
        return _start_new_lead(bridge, pending, now)

    try:
        snapshot = bridge.swarm.get_snapshot()
    except Exception as exc:
        LOG.warning("swarm snapshot failed while pumping lead queue: %s", exc)
        return 0

    exists, alive, state = _lead_chair_status(snapshot, lead_sid)
    if not exists:
        bridge.store.delete_meta(LEAD_META_SESSION)
        return _start_new_lead(bridge, pending, now)

    if not alive:
        try:
            bridge.swarm.resume_chat(lead_sid)
            LOG.info("resumed persistent Flow Lead chat %s", lead_sid)
        except Exception as exc:
            LOG.warning("could not resume Flow Lead chat %s (%s); starting fresh", lead_sid, exc)
            bridge.store.delete_meta(LEAD_META_SESSION)
            return _start_new_lead(bridge, pending, now)
        return 0

    if state in BUSY_LEAD_STATES:
        return 0

    batch_text = _format_event_batch(pending)
    try:
        bridge.swarm.send_message(lead_sid, batch_text)
    except Exception as exc:
        fails = bridge.record_failure("lead:send")
        LOG.warning("send to Flow Lead chat %s failed (%d/%d): %s", lead_sid, fails, MAX_LEAD_FAILURES, exc)
        if fails >= MAX_LEAD_FAILURES:
            bridge.store.mark_lead_events_status([int(e["id"]) for e in pending], "failed", int(now))
            bridge.clear_failure("lead:send")
        return 0

    bridge.clear_failure("lead:send")
    bridge.store.mark_lead_events_status([int(e["id"]) for e in pending], "delivered", int(now))
    LOG.info("delivered %d trigger(s) to Flow Lead chat %s", len(pending), lead_sid)
    return len(pending)


def enqueue_trigger(
    bridge: Bridge,
    *,
    event_key: str,
    source: str,
    item_key: str,
    title: str,
    payload: str,
    now_unix_secs: int | None = None,
) -> dict[str, Any]:
    queued = bridge.store.enqueue_lead_event(
        event_key=event_key,
        source=source,
        item_key=item_key,
        title=title,
        payload=payload,
        now_unix_secs=now_unix_secs,
    )

    if not queued:
        return {"status": "duplicate", "event_key": event_key}

    bridge.store.record_event(event_key, source, "queued_for_lead", now_unix_secs=now_unix_secs)
    delivered = pump_lead_queue_once(bridge, now_unix_secs=now_unix_secs)
    return {
        "status": "sent_to_lead" if delivered else "queued_for_lead",
        "event_key": event_key,
    }
