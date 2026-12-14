#!/usr/bin/env python3
"""Helper CLI used by the persistent Flow Lead chat to inspect Swarm and delegate work."""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import sqlite3
import sys
import time
from typing import Any

from flow_clients import ComposioClient, SwarmClient, chair_of, project_cwd_of, reply_hash
from flow_lead import is_lead_title, lead_session_ids
from flow_store import Store

CMD_LIST = "list-chats"
CMD_PENDING_EVENTS = "pending-events"
CMD_READ = "read-chat"
CMD_SPAWN = "spawn"
CMD_FOLLOWUP = "followup"
CMD_SKIP = "skip"
CMD_NOTIFY = "notify-dm"
DEFAULT_NOTIFY_SOURCE = "slack_dm"
DEFAULT_LIST_LIMIT = 30
DEFAULT_ARCHIVED_LIMIT = 20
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


def _sessions(snapshot: dict[str, Any]):
    def by_id(key: str) -> dict[str, dict[str, Any]]:
        return {s["id"]: s for s in snapshot.get(key) or [] if isinstance(s, dict) and s.get("id")}

    active, archived = by_id("sessions"), by_id("archived")
    # Only an unarchived successor blocks its source (store::continuation_source_state).
    newer = {s["continuation_of"] for s in active.values() if s.get("continuation_of")}
    return active, archived, newer


def _chat_state(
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


def _archive_titles(swarm: SwarmClient) -> dict[str, str]:
    return {s["id"]: s.get("title") or "" for s in swarm.list_archived_sessions() if s.get("id")}


def list_chats(
    store: Store, swarm: SwarmClient, limit: int = DEFAULT_LIST_LIMIT,
    archived_limit: int = DEFAULT_ARCHIVED_LIMIT,
) -> dict[str, Any]:
    snapshot = swarm.get_snapshot()
    active, archived, newer = _sessions(snapshot)
    leads = lead_session_ids(store)
    flow = {r["swarm_session_id"]: r for r in store.list_recent_threads(limit=100)
            if r.get("swarm_session_id")}

    rows = []
    for chat in swarm.get_tree().get("chats") or []:
        if not isinstance(chat, dict) or is_lead_title(chat.get("title") or ""):
            continue
        sel = chat.get("selection") if isinstance(chat.get("selection"), dict) else {}
        sid = sel.get("chat")
        if not sid or sid in leads or sid in newer or sid in archived or chat.get("archived"):
            continue
        session = active.get(sid) or {}

        rows.append({
            "session_id": sid,
            **_flow_fields(flow.get(sid, {})),
            "title": chat.get("title") or sid,
            "workspace": sel.get("workspace") or session.get("workspace") or "",
            "status": chat.get("status") or "",
            "age": chat.get("age") or "",
            "fields": [f["text"] for f in chat.get("fields") or [] if isinstance(f, dict) and f.get("text")],
        })

    for row in store.list_starting_threads():
        rows.insert(0, {
            **_chat_state(snapshot, {"id": ""}, False),
            **_flow_fields(row),
            "title": row.get("chat_title") or row["item_key"],
            "workspace": row.get("swarm_workspace") or "",
            "status": "starting", "chair_state": "starting", "age": "0s", "fields": [],
        })

    visible = rows[:max(0, limit)]
    for row in visible:
        sid = row["session_id"]
        if sid:
            row.update(_chat_state(snapshot, active.get(sid) or {"id": sid}, False))

    recent = [s for sid, s in archived.items() if sid not in leads and sid not in newer]
    titles = {}
    if recent and archived_limit > 0:
        try:
            titles = _archive_titles(swarm)
        except (RuntimeError, OSError):
            pass  # History is still readable. Follow-up rechecks the title before activation.

    recent = [s for s in recent if not is_lead_title(titles.get(s["id"]) or s.get("title") or "")]
    recent.sort(key=lambda s: s.get("archivedAt") or 0, reverse=True)
    page = recent[:max(0, archived_limit)]

    archive_rows = []
    for session in page:
        sid = session["id"]
        archive_rows.append({
            **_chat_state(snapshot, session, True),
            **_flow_fields(flow.get(sid, {})),
            "title": titles.get(sid) or session.get("title") or flow.get(sid, {}).get("chat_title") or sid,
            "workspace": session.get("workspace") or session.get("cwd") or "",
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
    start_id = swarm.begin_chat(cwd=cwd, role=role, prompt=prompt_text, place={"kind": "new"})

    store.save_thread(
        item_key=item_key,
        source=source,
        swarm_start_id=start_id,
        swarm_role=role,
        chat_title=title,
        status="starting",
        source_url=source_url or None,
        github_pr_number=pr_number,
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
    active, archived, newer = _sessions(snapshot)
    if session_id in newer:
        raise RuntimeError("chat superseded; run list-chats again")
    session = active.get(session_id) or archived.get(session_id)
    if not session:
        raise RuntimeError("chat unavailable; run list-chats again")

    was_archived = session_id in archived
    if session_id in lead_session_ids(store):
        raise RuntimeError("cannot follow up in a Flow Lead chat")
    if was_archived:
        target = _archive_titles(swarm).get(session_id) or session.get("title")
    else:
        target = next((c.get("title") for c in swarm.get_tree().get("chats") or []
                       if (c.get("selection") or {}).get("chat") == session_id), None)
    if is_lead_title(target or ""):
        raise RuntimeError("cannot follow up in a Flow Lead chat")

    state = _chat_state(snapshot, session, was_archived)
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
    swarm.send_message(session_id, message_text, flow_followup=True)

    # Match by item_key first, then by session_id so one live chat never gets duplicate thread rows.
    existing = store.get_thread(item_key)
    if not existing or existing.get("swarm_session_id") != session_id:
        existing = store.get_thread_by_session(session_id)

    if existing and existing.get("swarm_session_id") == session_id:
        tracked_key = str(existing["item_key"])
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
    slack_cfg = cfg.get("slack") or {}
    draft_dm = str(slack_cfg.get("draft_dm_channel_id") or "")
    if not draft_dm:
        raise RuntimeError("slack.draft_dm_channel_id is not configured")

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
