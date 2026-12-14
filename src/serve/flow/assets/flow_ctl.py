#!/usr/bin/env python3
"""Helper CLI used by the persistent Flow Lead chat to inspect Swarm and delegate work."""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import shlex
import sqlite3
import sys
import time
from typing import Any

from flow_chats import (
    DEFAULT_ARCHIVED_LIMIT, DEFAULT_LIST_LIMIT, archive_titles, chat_state, list_chats, sessions,
)
from flow_clients import (
    SOURCE_GITHUB_PR,
    SOURCE_SLACK_MONITOR,
    ComposioClient,
    SwarmClient,
    draft_dm_channel,
    project_cwd_of,
    reply_hash,
)
from flow_github import pr_header, pr_url
from flow_lead import is_lead_title, lead_session_ids
from flow_monitor import monitor_private_meta_key
from flow_store import Store

CMD_LIST = "list-chats"
CMD_PENDING_EVENTS = "pending-events"
CMD_READ = "read-chat"
CMD_SPAWN = "spawn"
CMD_FOLLOWUP = "followup"
CMD_SKIP = "skip"
CMD_NOTIFY = "notify-dm"
DEFAULT_NOTIFY_SOURCE = "slack_dm"
MAX_PENDING_EVENTS_LIMIT = 50


def _record_unique_event(
    store: Store,
    key_prefix: str,
    source: str,
    disposition: str,
    *,
    item_key: str | None = None,
) -> bool:
    ns = time.time_ns()
    for offset in range(16):
        if store.record_event(f"{key_prefix}@{ns + offset}", source, disposition, item_key=item_key):
            return True
    return False


def _load_runtime(config_path: pathlib.Path) -> tuple[dict[str, Any], Store, SwarmClient, ComposioClient]:
    cfg = json.loads(config_path.read_text(encoding="utf-8"))
    store = Store(config_path.parent / "state.sqlite")
    swarm_cfg = cfg["swarm"]
    swarm = SwarmClient(base_url=swarm_cfg["api_url"], token_path=swarm_cfg["token_path"])
    composio = ComposioClient(cfg["composio_bin"])
    return cfg, store, swarm, composio


def _missing_event_reason(
    store: Store,
    event_key: str,
    *,
    has_more_sent: bool,
    sent_capped: bool,
) -> str:
    row = store.get_lead_event(event_key)
    if row is None:
        return "not_found"

    status = str(row["status"])
    if status in ("pending", "starting"):
        return f"queued_{status}"
    if status != "delivered":
        return status
    if has_more_sent or sent_capped:
        return "outside_sent_page"
    return "already_decided"


def pending_events(
    store: Store,
    swarm: SwarmClient,
    *,
    limit: int = DEFAULT_LIST_LIMIT,
    include_payload: bool = False,
    event_key: str = "",
) -> dict[str, Any]:
    """Return delivered triggers that do not yet have a recorded Lead decision via `/api/flow`."""
    flow = swarm.get_flow()
    sent_raw: list[dict[str, Any]] = flow["sent_events"]
    sent_total: int = flow["sent_total"]
    sent_capped: bool = flow["sent_capped"]
    capped_limit = max(1, min(limit, MAX_PENDING_EVENTS_LIMIT))

    wanted_key = event_key.strip()
    if wanted_key:
        selected = [ev for ev in sent_raw if ev["event_key"] == wanted_key]

        if not selected:
            reason = _missing_event_reason(
                store,
                wanted_key,
                has_more_sent=sent_total > len(sent_raw),
                sent_capped=sent_capped,
            )

            return {
                "events": [],
                "total": 0,
                "truncated": reason == "outside_sent_page",
                "capped": sent_capped,
                "reason": reason,
            }

        total = len(selected)
        with_payload = True
    else:
        selected = sent_raw[:capped_limit]
        total = sent_total
        with_payload = include_payload

    out: list[dict[str, Any]] = []
    for ev in selected:
        item: dict[str, Any] = {
            "event_key": ev["event_key"],
            "item_key": ev["item_key"],
            "source": ev["source"],
            "title": ev["title"],
            "status": ev["status"],
            "created_unix_secs": ev["created_unix_secs"],
            "delivered_unix_secs": ev.get("delivered_unix_secs"),
        }

        if with_payload:
            row = store.get_lead_event(ev["event_key"])
            item["payload"] = row["payload"] if row else ""
        out.append(item)

    return {
        "events": out,
        "total": total,
        "truncated": total > len(out),
        "capped": sent_capped,
    }


def read_chat(swarm: SwarmClient, session_id: str, tail: int = 20) -> dict[str, Any]:
    rows, older = swarm.get_rows(session_id, tail=tail)
    out: list[dict[str, str]] = []
    for row in rows:
        body = row.get("body")
        kind = str(body.get("kind") or "") if isinstance(body, dict) else ""
        if kind not in {"user", "assistant"}:
            continue
        text = str(row.get("text") or "").strip()
        if text:
            out.append({"role": kind, "text": text[:2000]})
    return {"messages": out, "truncated": older or len(rows) >= tail}


def _resolved_pr_number(source: str, item_key: str, pr_number: int | None) -> int | None:
    if source == SOURCE_GITHUB_PR and item_key.startswith(f"{SOURCE_GITHUB_PR}:"):
        raw = item_key.split(":", 1)[1].strip()
        if raw.isdigit():
            parsed = int(raw)
            if pr_number is not None and pr_number != parsed:
                raise ValueError(f"--pr {pr_number} conflicts with item key {item_key}")
            return parsed if parsed > 0 else None
    return pr_number if pr_number is not None and pr_number > 0 else None


def spawn_chat(
    cfg: dict[str, Any],
    store: Store,
    swarm: SwarmClient,
    *,
    source: str,
    item_key: str,
    title: str,
    role: str,
    prompt_text: str,
    source_url: str = "",
    pr_number: int | None = None,
    head_oid: str = "",
) -> dict[str, Any]:
    cwd = project_cwd_of(cfg)
    effective_pr = _resolved_pr_number(source, item_key, pr_number)
    place: dict[str, Any] = {"kind": "new"}
    if source == SOURCE_GITHUB_PR:
        repo = str((cfg.get("github") or {}).get("repo") or "").strip()
        if not repo:
            raise ValueError("Set github.repo before starting a Flow PR review")
        if effective_pr is None:
            raise ValueError("Provide a positive PR number with --pr or the github_pr item key")

        url = pr_url(repo, effective_pr)
        if source_url and source_url.lower() != url.lower():
            raise ValueError(f"--source-url does not match {url}")
        thread = store.get_thread(item_key)
        if thread and thread["source_url"] and thread["source_url"].lower() != url.lower():
            raise ValueError(f"The existing thread belongs to a different PR than {url}")
        source_url = url

        key = f"{SOURCE_GITHUB_PR}:{effective_pr}"
        if store.has_conflicting_lead_header(source, key, pr_header(effective_pr, url)):
            raise ValueError(f"The queued PR does not match {url}. Check github.repo and the trigger.")
        place = {"kind": "flow-pr", "number": effective_pr, "repo": repo}

    if source == SOURCE_SLACK_MONITOR:
        branch = str((cfg.get("github") or {}).get("base_branch") or "main").strip()
        instructions, boundary, payload = prompt_text.partition("\n<untrusted_context>")
        prompt_text = instructions.replace("@FLOW_BASE_ARG@", shlex.quote(branch)) + boundary + payload

    start_id = swarm.begin_chat(cwd=cwd, role=role, prompt=prompt_text, place=place)

    store.save_thread(
        item_key=item_key,
        source=source,
        swarm_start_id=start_id,
        swarm_role=role,
        chat_title=title,
        status="starting",
        source_url=source_url or None,
        github_pr_number=effective_pr,
        github_head_oid=head_oid or None,
    )

    store.record_event(f"lead_spawn:{item_key}:{start_id}", source, "lead_spawned", item_key=item_key)
    return {"ok": True, "action": "spawned", "start_id": start_id, "item_key": item_key}


def followup_chat(
    store: Store,
    swarm: SwarmClient,
    *,
    session_id: str,
    source: str,
    item_key: str,
    message_text: str,
    title: str = "",
    source_url: str = "",
    pr_number: int | None = None,
    head_oid: str = "",
) -> dict[str, Any]:
    snapshot = swarm.get_snapshot()
    active, archived, newer = sessions(snapshot)
    if session_id in newer:
        raise RuntimeError("chat superseded; run list-chats again")
    session = active.get(session_id) or archived.get(session_id)
    if not session:
        raise RuntimeError("chat unavailable; run list-chats again")

    was_archived = session_id in archived
    if session_id in lead_session_ids(store):
        raise RuntimeError("cannot follow up in a Flow Lead chat")
    if was_archived:
        target = archive_titles(swarm).get(session_id) or session.get("title")
    else:
        target = next((c.get("title") for c in swarm.get_tree().get("chats") or []
                       if (c.get("selection") or {}).get("chat") == session_id), None)
    if is_lead_title(target or ""):
        raise RuntimeError("cannot follow up in a Flow Lead chat")

    state = chat_state(snapshot, session, was_archived)
    resumed = False
    if not state["cwd_exists"]:
        raise RuntimeError("worktree missing; spawn a new chat with the prior context")
    if not state["resumable"]:
        raise RuntimeError("cannot resume this chair; spawn a new chat with the prior context")

    if was_archived or not state["chair_alive"]:
        result = swarm.resume_chat(session_id, flow_archived=was_archived)
        resumed = result["resumed"]

    # Native log discovery can be unavailable until the chat is active.
    prior_hash = reply_hash(swarm.last_assistant_text(session_id, prior=True)) or None
    existing = store.get_thread(item_key)
    if not existing or existing.get("swarm_session_id") != session_id:
        existing = store.get_thread_by_session(session_id)

    # A session can be visible before its starting row has a session ID. Latch privacy
    # before the POST: Swarm can accept the follow-up even if the response times out.
    if not existing:
        store.set_meta(monitor_private_meta_key(session_id), "1")
    elif existing["source"] == SOURCE_SLACK_MONITOR and (
        source != SOURCE_SLACK_MONITOR or item_key != existing["item_key"]
    ):
        store.set_meta(monitor_private_meta_key(existing["item_key"]), "1")

    swarm.send_message(session_id, message_text, flow_followup=True)

    # The watcher may have attached a starting chat during the POST.
    existing = store.get_thread_by_session(session_id)
    if existing:
        tracked_key = existing["item_key"]
        store.reopen_for_followup(
            tracked_key,
            github_head_oid=head_oid or None,
            last_delivered_hash=prior_hash,
        )

    else:
        tracked_key = item_key
        store.save_thread(
            item_key=item_key,
            source=source,
            swarm_session_id=session_id,
            chat_title=title or item_key,
            status="open",
            source_url=source_url or None,
            github_pr_number=pr_number,
            github_head_oid=head_oid or None,
            last_delivered_hash=prior_hash,
        )

    _record_unique_event(
        store,
        f"lead_followup:{item_key}:{session_id[:8]}",
        source,
        "lead_followup",
        item_key=tracked_key,
    )
    return {
        "ok": True, "action": "followup", "session_id": session_id,
        "item_key": tracked_key, "unarchived": was_archived, "resumed": resumed,
    }


def skip_trigger(store: Store, *, source: str, item_key: str, reason: str) -> dict[str, Any]:
    recorded = _record_unique_event(
        store,
        f"lead_skip:{item_key}",
        source,
        f"lead_skipped: {reason[:120]}",
    )
    result: dict[str, Any] = {"ok": True, "action": "skipped", "item_key": item_key, "reason": reason}
    if not recorded:
        result["recorded"] = False
    return result


def notify_dm(
    cfg: dict[str, Any],
    composio: ComposioClient,
    store: Store,
    message_text: str,
    *,
    source: str = DEFAULT_NOTIFY_SOURCE,
    item_key: str = "",
) -> dict[str, Any]:
    draft_dm = draft_dm_channel(cfg.get("slack") or {})
    if not draft_dm:
        raise RuntimeError("slack.draft_dm_channel_id must be a Slack DM channel ID")

    ts = composio.send_slack_message(draft_dm, message_text)
    key_part = item_key.strip()
    source_val = source.strip() or DEFAULT_NOTIFY_SOURCE

    # Non-thread decisions leave events.item_key NULL to satisfy the threads FK.
    # A DB write failure after the DM already sent must not crash and trigger a duplicate send.
    try:
        recorded = _record_unique_event(store, f"lead_notify_dm:{key_part}", source_val, "lead_notified_dm")
    except sqlite3.Error as exc:
        recorded = False
        print(f"flow_ctl: warning: DM sent (ts={ts}) but event record failed: {exc}", file=sys.stderr)

    result: dict[str, Any] = {"ok": True, "action": "notified_dm", "channel": draft_dm, "ts": ts}
    if not recorded:
        result["recorded"] = False
    return result


def _build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(description="Swarm Flow Lead helper CLI")
    parser.add_argument(
        "--config",
        default=str(pathlib.Path(__file__).resolve().parent / "config.json"),
    )
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_list = sub.add_parser(CMD_LIST)
    p_list.add_argument("--limit", type=int, default=DEFAULT_LIST_LIMIT)
    p_list.add_argument("--archived-limit", type=int, default=DEFAULT_ARCHIVED_LIMIT)
    p_list.add_argument("--no-archived", action="store_true")

    p_pending = sub.add_parser(CMD_PENDING_EVENTS)
    p_pending.add_argument("--limit", type=int, default=DEFAULT_LIST_LIMIT)
    p_pending.add_argument("--include-payload", action="store_true")
    p_pending.add_argument("--event-key", default="")

    p_read = sub.add_parser(CMD_READ)
    p_read.add_argument("session_id")
    p_read.add_argument("--tail", type=int, default=20)

    p_spawn = sub.add_parser(CMD_SPAWN)
    p_spawn.add_argument("--source", required=True)
    p_spawn.add_argument("--item-key", required=True)
    p_spawn.add_argument("--title", required=True)
    p_spawn.add_argument("--role", default="chat")
    p_spawn.add_argument("--prompt-file", required=True)
    p_spawn.add_argument("--source-url", default="")
    p_spawn.add_argument("--pr", type=int, default=None)
    p_spawn.add_argument("--head-oid", default="")

    p_fu = sub.add_parser(CMD_FOLLOWUP)
    p_fu.add_argument("--session", required=True)
    p_fu.add_argument("--source", required=True)
    p_fu.add_argument("--item-key", required=True)
    p_fu.add_argument("--message-file", required=True)
    p_fu.add_argument("--title", default="")
    p_fu.add_argument("--source-url", default="")
    p_fu.add_argument("--pr", type=int, default=None)
    p_fu.add_argument("--head-oid", default="")

    p_skip = sub.add_parser(CMD_SKIP)
    p_skip.add_argument("--source", required=True)
    p_skip.add_argument("--item-key", required=True)
    p_skip.add_argument("--reason", required=True)

    p_dm = sub.add_parser(CMD_NOTIFY)
    p_dm.add_argument("--source", default=DEFAULT_NOTIFY_SOURCE)
    p_dm.add_argument("--item-key", default="")
    p_dm.add_argument("--message-file", required=True)
    return parser


def _dispatch(
    args: argparse.Namespace,
    cfg: dict[str, Any],
    store: Store,
    swarm: SwarmClient,
    composio: ComposioClient,
) -> Any:
    if args.cmd == CMD_LIST:
        return list_chats(store, swarm, args.limit, 0 if args.no_archived else args.archived_limit)
    if args.cmd == CMD_PENDING_EVENTS:
        return pending_events(
            store,
            swarm,
            limit=args.limit,
            include_payload=args.include_payload,
            event_key=args.event_key,
        )
    if args.cmd == CMD_READ:
        return read_chat(swarm, args.session_id, tail=args.tail)

    if args.cmd == CMD_SPAWN:
        prompt_text = pathlib.Path(args.prompt_file).read_text(encoding="utf-8")
        return spawn_chat(
            cfg, store, swarm,
            source=args.source, item_key=args.item_key, title=args.title,
            role=args.role, prompt_text=prompt_text, source_url=args.source_url,
            pr_number=args.pr, head_oid=args.head_oid,
        )

    if args.cmd == CMD_FOLLOWUP:
        msg_text = pathlib.Path(args.message_file).read_text(encoding="utf-8")
        return followup_chat(
            store, swarm,
            session_id=args.session, source=args.source, item_key=args.item_key,
            message_text=msg_text, title=args.title, source_url=args.source_url,
            pr_number=args.pr, head_oid=args.head_oid,
        )

    if args.cmd == CMD_SKIP:
        return skip_trigger(store, source=args.source, item_key=args.item_key, reason=args.reason)

    msg_text = pathlib.Path(args.message_file).read_text(encoding="utf-8")
    return notify_dm(cfg, composio, store, msg_text, source=args.source, item_key=args.item_key)


def main(argv: list[str] | None = None) -> int:
    args = _build_parser().parse_args(argv)
    cfg, store, swarm, composio = _load_runtime(pathlib.Path(args.config))

    try:
        result = _dispatch(args, cfg, store, swarm, composio)
        print(json.dumps(result, indent=2))
        sys.stdout.flush()
        return 0
    except BrokenPipeError:
        devnull = os.open(os.devnull, os.O_WRONLY)
        os.dup2(devnull, sys.stdout.fileno())
        os.close(devnull)
        return 0
    finally:
        store.close()


if __name__ == "__main__":
    raise SystemExit(main(sys.argv[1:]))
