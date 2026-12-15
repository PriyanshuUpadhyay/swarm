"""Deterministic event routing, debouncing, concurrency capping, and dispatch for Flow."""

from __future__ import annotations

from email.utils import parsedate_to_datetime
from functools import partial
import json
import logging
import math
from pathlib import Path
import random
import shlex
import re
import time
from urllib.error import HTTPError, URLError
from typing import TYPE_CHECKING, Any, TypedDict

from flow_chats import (
    SEEDED_SENTINEL, allows_history, archived_session, find_target_thread, format_related_chats, session_status,
)
from flow_clients import (
    BLOCKED_AGENT_STATES,
    SOURCE_GITHUB_PR,
    SOURCE_SLACK_MONITOR,
    fresh_config,
    render_template,
    reply_hash,
)
from flow_queue import DISPATCH_BATCH_SIZE

if TYPE_CHECKING:
    from bridge import Bridge

_DEFAULTS = json.loads(Path(__file__).with_name("rule_defaults.json").read_text(encoding="utf-8"))
DEFAULT_MAX_CONCURRENT_CHATS = _DEFAULTS["max_concurrent_chats"]
DEFAULT_PR_DEBOUNCE_SECS = _DEFAULTS["debounce_secs"]
DEFAULT_PR_DEBOUNCE_MAX_SECS = _DEFAULTS["debounce_max_secs"]
DEFAULT_IGNORE_HEAD_BRANCHES = _DEFAULTS["ignore_head_branches"]
DEFAULT_IGNORE_TITLE_PATTERNS = _DEFAULTS["ignore_title_patterns"]
MAX_DISPATCH_ATTEMPTS = 5

LOG = logging.getLogger("flow-composio-bridge")


def _now_ts(now_unix_secs: float | None) -> int:
    return int(time.time() if now_unix_secs is None else now_unix_secs)


def evaluate_github_pr_rules(
    gh_cfg: dict[str, Any], base_branch: str, pr: dict[str, Any]
) -> tuple[str | None, str]:
    """Evaluate deterministic GitHub PR noise filters.

    Returns (action, reason):
      - (None, "") when the PR should proceed
      - ("ignore_transient", reason) for Draft PRs (do not burn event_key so marking Ready still triggers)
      - ("rule_skip", reason) for release/FF PRs (record rule_skipped:<reason> once per head commit)
    """
    if gh_cfg.get("ignore_drafts", True) and bool(pr.get("isDraft")):
        return "ignore_transient", "draft PR"

    if not gh_cfg.get("ignore_release_prs", True):
        return None, ""

    head_ref = str(pr.get("headRefName") or "").strip()
    base_ref = str(pr.get("baseRefName") or "").strip()
    title = str(pr.get("title") or "").strip()

    if head_ref and base_branch and head_ref == base_branch:
        return "rule_skip", f"release branch PR ({head_ref} -> {base_ref or 'target'})"

    raw_branches = gh_cfg.get("ignore_head_branches")
    ignored_branches = (
        [str(b).strip() for b in raw_branches if str(b).strip()]
        if isinstance(raw_branches, list)
        else list(DEFAULT_IGNORE_HEAD_BRANCHES)
    )
    if head_ref and head_ref in ignored_branches:
        return "rule_skip", f"ignored head branch ({head_ref})"

    raw_patterns = gh_cfg.get("ignore_title_patterns")
    patterns = (
        [str(p) for p in raw_patterns if str(p).strip()]
        if isinstance(raw_patterns, list)
        else list(DEFAULT_IGNORE_TITLE_PATTERNS)
    )
    for pat in patterns:
        try:
            if re.search(pat, title, re.IGNORECASE):
                return "rule_skip", f"ignored PR title ({pat})"
        except re.error:
            if pat.lower() in title.lower():
                return "rule_skip", f"ignored PR title ({pat})"

    return None, ""


class DispatchPayload(TypedDict):
    role: str
    prompt_template: str
    prompt_vars: dict[str, str]
    followup_text: str
    source_url: str
    pr_number: int | None
    head_oid: str
    related_prs: list[int]
    related_linear_keys: list[str]


def enqueue_dispatch(
    bridge: Bridge,
    *,
    event_key: str,
    source: str,
    item_key: str,
    title: str,
    payload: DispatchPayload,
    debounce_secs: int = 0,
    debounce_max_secs: int = DEFAULT_PR_DEBOUNCE_MAX_SECS,
    pump_immediately: bool = True,
    now_unix_secs: float | None = None,
) -> dict[str, Any]:
    """Queue a normalized trigger into dispatch_queue and optionally dispatch immediately."""
    now = _now_ts(now_unix_secs)

    inserted, status, _ = bridge.store.upsert_dispatch_event(
        item_key=item_key,
        event_key=event_key,
        source=source,
        title=title,
        payload_json=json.dumps(
            dict(payload, project_cwd=bridge.project_cwd(), repository=bridge.repo(),
                 delivery_scope=bridge.delivery_scope()), ensure_ascii=False
        ),
        debounce_secs=debounce_secs,
        debounce_max_secs=debounce_max_secs,
        now_unix_secs=now,
    )
    if not inserted:
        return {"status": "duplicate", "event_key": event_key}

    if pump_immediately and status == "queued" and not bridge.is_paused():
        # A busy dispatcher or completion watcher will drain the durable queue.
        if bridge.dispatch_lock.acquire(blocking=False):
            try:
                _pump_dispatch_queue_locked(bridge, now_unix_secs)
            finally:
                bridge.dispatch_lock.release()

        disposition = bridge.store.event_disposition(event_key)
        if disposition in ("rule_spawned", "rule_followup"):
            status = "dispatched"
        elif disposition:
            status = disposition

    return {"status": status, "event_key": event_key}


def _retry_after(error: Exception | None, now: int) -> int:
    if not isinstance(error, HTTPError) or error.code not in (429, 503) or not error.headers:
        return 0
    value = (error.headers.get("Retry-After") or "").strip()
    try:
        if value.isascii() and value.isdecimal():
            return min(int(value), (1 << 63) - 1 - now)
        return max(0, int(parsedate_to_datetime(value).timestamp()) - now)
    except (ValueError, TypeError, OverflowError, OSError):
        return 0


def _retry_dispatch(
    bridge: Bridge, row: dict[str, Any], now_unix_secs: float | None,
    error: Exception | None = None, *, posting: bool = False, transcript: bool = False
) -> None:
    failures = (row["failures"] or 0) + 1
    event_key = row["event_key"]
    if isinstance(error, HTTPError) and 400 <= error.code < 500:
        # A live chair can precede registration of its first transcript.
        if error.code not in (408, 429) and not (transcript and error.code == 404):
            if row["resume_accepted"]:
                bridge.store.hold_dispatch(event_key)
            else:
                bridge.store.fail_dispatch_event(event_key)
            return

    cause = error.reason if isinstance(error, URLError) else error
    rejected = isinstance(cause, ConnectionRefusedError) or (
        isinstance(error, HTTPError) and error.code == 429
    )
    exhausted = failures >= MAX_DISPATCH_ATTEMPTS
    if (posting and not rejected) or (exhausted and row["resume_accepted"]):
        bridge.store.hold_dispatch(event_key)
        return

    if exhausted:
        LOG.error("dispatch attempts exhausted for %s", event_key)
        bridge.store.fail_dispatch_event(event_key)
        return

    # Retry-After starts at response receipt, not at the beginning of the queue scan.
    now = math.ceil(time.time() if now_unix_secs is None else now_unix_secs)
    delay_secs = max(_retry_after(error, now), random.randint(1, 2**failures))
    bridge.store.release_dispatch_event(event_key, now, failures=failures, delay_secs=delay_secs)


def _resume_for_followup(
    bridge: Bridge, row: dict[str, Any], sid: str, now_unix_secs: float | None, *, archived: bool
) -> None:
    # An accepted resume is asynchronous. Wait for a live chair, never launch a
    # second pane just because the next snapshot hasn't caught up.
    if row["resume_accepted"]:
        _retry_dispatch(bridge, row, now_unix_secs)
        return

    try:
        if archived:
            bridge.swarm.resume_chat(sid, flow_archived=True)
        else:
            bridge.swarm.resume_chat(sid)
    except Exception as exc:
        LOG.exception("could not resume Flow chat %s for %s", sid, row["event_key"])
        _retry_dispatch(bridge, row, now_unix_secs, exc, posting=True)
        return

    bridge.store.release_dispatch_event(row["event_key"], _now_ts(now_unix_secs), resumed=True)


def _dispatch_followup(
    bridge: Bridge,
    row: dict[str, Any],
    target: dict[str, Any],
    prior_hash: str | None,
    payload: dict[str, Any],
    now_unix_secs: float | None,
) -> bool:
    now = _now_ts(now_unix_secs)
    sid = str(target["swarm_session_id"])
    tracked_key = str(target["item_key"])
    event_key = row["event_key"]
    head_oid = str(payload.get("head_oid") or "") or None

    try:
        bridge.swarm.send_message(sid, str(payload["followup_text"]))
    except Exception as exc:
        LOG.exception("follow-up send to %s failed for %s", sid, event_key)
        # The guarded CLI can also return conflict after typing, before Enter is acknowledged.
        if isinstance(exc, HTTPError) and exc.code == 409:
            bridge.store.hold_dispatch(event_key)
        else:
            _retry_dispatch(bridge, row, now_unix_secs, exc, posting=True)
        return False

    bridge.store.reopen_for_followup(
        tracked_key,
        event_key=event_key,
        github_head_oid=head_oid,
        delivery_scope=payload.get("delivery_scope"),
        last_delivered_hash=prior_hash,
        now_unix_secs=now,
    )

    LOG.info("routed %s as follow-up to session %s (%s)", event_key, sid, tracked_key)
    return True


def _spawn_prompt(bridge: Bridge, payload: dict[str, Any], prior: list[dict[str, Any]]) -> str:
    prompt_vars = dict(payload.get("prompt_vars") or {})
    prompt_vars["related_chats"] = format_related_chats(bridge, prior)
    template = bridge.load_prompt_template(str(payload["prompt_template"]))
    template = template.replace("@FLOW_BASE_ARG@", shlex.quote(bridge.base_branch()))
    return render_template(template, prompt_vars)


def _dispatch_spawn(
    bridge: Bridge,
    row: dict[str, Any],
    payload: dict[str, Any],
    prompt: str,
    now_unix_secs: float | None,
) -> bool:
    now = _now_ts(now_unix_secs)
    event_key = row["event_key"]
    role = str(payload.get("role") or bridge.swarm_role(row["source"]))
    posting = False
    try:
        place: dict[str, Any] = {"kind": "flow-new"}
        if row["source"] == SOURCE_GITHUB_PR:
            place = {"kind": "flow-pr", "number": payload["pr_number"], "repo": payload["repository"]}

        posting = True
        start_id = bridge.swarm.begin_chat(
            cwd=payload["project_cwd"],
            role=role,
            prompt=prompt,
            place=place,
        )
    except Exception as exc:
        LOG.exception("failed starting Swarm chat for %s", event_key)
        _retry_dispatch(bridge, row, now_unix_secs, exc, posting=posting)
        return False

    bridge.store.save_thread(
        item_key=row["item_key"],
        event_key=event_key,
        source=row["source"],
        swarm_start_id=start_id,
        delivery_scope=payload.get("delivery_scope"),
        swarm_role=role,
        chat_title=row["title"],
        status="starting",
        source_url=str(payload.get("source_url") or "") or None,
        github_pr_number=payload.get("pr_number"),
        github_head_oid=str(payload.get("head_oid") or "") or None,
        now_unix_secs=now,
    )

    LOG.info("spawned Flow chat (%s) for %s", start_id, event_key)
    return True


def _chat_limit(cfg: dict[str, Any]) -> int:
    limit = cfg.get("swarm", {}).get("max_concurrent_chats", DEFAULT_MAX_CONCURRENT_CHATS)
    if type(limit) is not int or limit < 0:
        raise ValueError("invalid max_concurrent_chats")
    return limit


def _current_limit(bridge: Bridge) -> int | None:
    try:
        return _chat_limit(fresh_config(bridge))
    except (OSError, ValueError, TypeError, AttributeError, RuntimeError):
        LOG.exception("cannot verify chat limit")
        return None


def _can_post(
    bridge: Bridge, row: dict[str, Any], payload: dict[str, Any], selected_scope: str, limit: int | None
) -> bool:
    try:
        if bridge.is_paused():
            return False
        if row["source"] == SOURCE_SLACK_MONITOR and not bridge.can_dispatch_monitor(
            row["item_key"], payload.get("delivery_scope", "")
        ):
            return False

        cfg = fresh_config(bridge)
        return (
            (limit is None or _chat_limit(cfg) == limit)
            and payload.get("project_cwd") == bridge.project_cwd()
            and payload.get("repository") == bridge.repo()
            and selected_scope == bridge.delivery_scope() == bridge.delivery_scope(cfg)
        )
    except (OSError, ValueError, TypeError, AttributeError, RuntimeError):
        LOG.exception("cannot verify dispatch settings for %s", row["event_key"])
        return False


def _pump_dispatch_queue_locked(bridge: Bridge, now_unix_secs: float | None) -> int:
    if bridge.is_paused():
        return 0

    now = _now_ts(now_unix_secs)
    bridge.store.promote_ready_debounced(now)
    snapshot = None
    # A newly eligible debounce may predate the event that owns a resume.
    # Let only the owner use the reserved slot until the follow-up is sent.
    held = bridge.store.resuming_items()
    attempts = dispatched = 0

    for row in bridge.store.iter_queued_events():
        if attempts >= DISPATCH_BATCH_SIZE or bridge.is_paused():
            break
        if snapshot is None:
            try:
                snapshot = bridge.swarm.get_snapshot()
            except Exception:
                LOG.exception("swarm snapshot failed while pumping dispatch queue")
                break
            if bridge.is_paused():
                break

        item_key = row["item_key"]
        event_key = row["event_key"]
        if item_key in held and not row["resume_item_key"]:
            continue

        try:
            payload = json.loads(row["payload_json"])
            if not isinstance(payload, dict):
                raise ValueError("expected an object")
            related_prs = [int(n) for n in (payload.get("related_prs") or [])]
            related_linear = [str(k) for k in (payload.get("related_linear_keys") or [])]
        except (ValueError, TypeError):
            LOG.exception("invalid payload_json in dispatch_queue for %s", event_key)
            bridge.store.settle_queued_event(event_key, "dispatch_failed")
            continue

        if payload.get("project_cwd") != bridge.project_cwd() or payload.get("repository") != bridge.repo():
            LOG.warning("workspace changed since intake for %s; not dispatching", event_key)
            bridge.store.settle_queued_event(event_key, "dispatch_failed")
            continue

        if row["source"] == SOURCE_SLACK_MONITOR and not bridge.can_dispatch_monitor(
            item_key, payload.get("delivery_scope", "")
        ):
            continue

        head_oid = payload.get("head_oid")
        if row["source"] == SOURCE_GITHUB_PR and head_oid:
            exact = bridge.store.get_thread(item_key)
            if exact and exact["status"] != SEEDED_SENTINEL and exact["github_head_oid"] == head_oid:
                bridge.store.settle_queued_event(event_key, "rule_skipped: head already tracked")
                continue

        selected_scope = bridge.delivery_scope()
        history_scope = selected_scope if selected_scope == payload.get("delivery_scope") else None
        if row["resume_item_key"]:
            held.discard(row["resume_item_key"])
            target = bridge.store.get_thread(row["resume_item_key"])
            prior = []
        else:
            target, prior = find_target_thread(
                bridge, item_key, related_prs, related_linear, snapshot, history_scope
            )

        tracked_key = target["item_key"] if target else item_key
        if (
            tracked_key in held
            or row["ready_after_unix_secs"] > now
            or (target and target["status"] == "starting")
        ):
            held.update((item_key, tracked_key))
            continue

        needs_slot = not target or target["status"] not in ("open", "waiting")
        sid = target["swarm_session_id"] if target else ""
        _, alive, state = session_status(snapshot, sid)
        if alive and state in BLOCKED_AGENT_STATES:
            held.update((item_key, tracked_key))
            continue

        resume = target is not None and not alive
        # A reserved resume bypasses target selection on later pumps.
        if (row["resume_item_key"] and target and (resume or row["resume_accepted"])
                and not allows_history(target, history_scope)):
            # Restoring settings can resolve a mismatch, but not a revoked scope.
            if row["resume_accepted"] or not target.get("delivery_scope"):
                bridge.store.settle_queued_event(event_key, "dispatch_failed")
            held.update((item_key, tracked_key))
            continue

        # Avoid prior reads at capacity. The claim enforces the limit atomically.
        if prior and not target:
            limit = _current_limit(bridge)
            if limit is None:
                break
            if limit and bridge.store.count_in_flight_threads() >= limit:
                held.add(item_key)
                continue

        # A poll can still cancel this head during transcript and template reads.
        prompt = ""
        prior_hash = None
        read_error = None
        try:
            if not target:
                prompt = _spawn_prompt(bridge, payload, prior)
            elif not resume:
                prior_hash = reply_hash(bridge.swarm.last_assistant_text(sid)) or None
        except Exception as exc:
            LOG.exception("cannot prepare dispatch for %s", event_key)
            read_error = exc

        # Do not pass intake in progress or advance the scan past this event.
        if not bridge.ingest_lock.acquire(blocking=False):
            break
        try:
            limit = None
            if needs_slot and not row["resume_item_key"]:
                limit = _current_limit(bridge)
                if limit is None:
                    break

            if not bridge.store.claim_dispatch_event(
                event_key,
                slot_limit=limit or 0,
                resume_item_key=tracked_key if target else None,
                resuming=resume,
                revoke_delivery=(
                    target is not None and not resume and read_error is None
                    and target.get("delivery_scope") != payload.get("delivery_scope")
                ),
                can_post=partial(_can_post, bridge, row, payload, selected_scope, limit),
            ):
                held.update((item_key, tracked_key))
                continue
        finally:
            bridge.ingest_lock.release()

        attempts += 1
        try:
            if read_error:
                _retry_dispatch(bridge, row, now_unix_secs, read_error, transcript=target is not None)
            elif resume:
                _resume_for_followup(bridge, row, sid, now_unix_secs, archived=bool(archived_session(snapshot, sid)))
            elif target is not None:
                if _dispatch_followup(bridge, row, target, prior_hash, payload, now_unix_secs):
                    dispatched += 1
                    continue
            elif _dispatch_spawn(bridge, row, payload, prompt, now_unix_secs):
                dispatched += 1
                continue

        except Exception:
            # A local write can fail after Swarm has accepted the request.
            bridge.store.hold_dispatch(event_key)
            raise

        # Later messages for this input or its linked chat must not jump a retry.
        held.update((item_key, tracked_key))

    return dispatched


def pump_dispatch_queue_once(bridge: Bridge, now_unix_secs: float | None = None) -> int:
    """Evaluate ready items in dispatch_queue and route each deterministically."""
    with bridge.dispatch_lock:
        return _pump_dispatch_queue_locked(bridge, now_unix_secs)
