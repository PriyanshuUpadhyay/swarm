"""Slack monitoring-channel alert poller relaying matching spikes to the persistent Flow Lead."""

from __future__ import annotations

import html
import logging
import re
from typing import TYPE_CHECKING, Any

from flow_clients import (
    REPLY_PREFIX,
    SOURCE_SLACK_MONITOR,
    slack_permalink,
    truncate_text,
    wrap_untrusted,
)
from flow_intake import MAX_INTAKE_ATTEMPTS, collect_slack_refs
from flow_lead import enqueue_trigger

if TYPE_CHECKING:
    from bridge import Bridge

MAX_MONITOR_CHANNELS = 10
MAX_MONITOR_HISTORY = 20
MAX_MONITOR_PAGES = 5
MAX_THREAD_REPLIES = 15
MAX_ALERT_CHARS = 6000
EMPTY_WATERMARK = "0.0"

MONITOR_CHANNEL_RE = re.compile(r"^C[A-Z0-9]{1,31}$")
SLACK_TS_RE = re.compile(r"^\d+\.\d+$")

LOG = logging.getLogger("flow-composio-bridge")


def monitor_item_key(channel: str, ts: str) -> str:
    return f"{SOURCE_SLACK_MONITOR}:{channel}:{ts}"


def monitor_private_meta_key(item_key: str) -> str:
    return f"monitor_private:{item_key}"


def parse_monitor_item_key(item_key: str) -> tuple[str, str] | None:
    """Parse `slack_monitor:<channel>:<thread_ts>` into (channel, thread_ts)."""
    parts = item_key.split(":", 2)
    if len(parts) != 3 or parts[0] != SOURCE_SLACK_MONITOR:
        return None

    channel, thread_ts = parts[1].strip(), parts[2].strip()
    if not MONITOR_CHANNEL_RE.match(channel) or not SLACK_TS_RE.match(thread_ts):
        return None
    return channel, thread_ts


def _append_unique_line(lines: list[str], seen: set[str], raw: Any) -> None:
    if not isinstance(raw, str):
        return
    cleaned = html.unescape(raw).strip()
    if cleaned and cleaned not in seen:
        seen.add(cleaned)
        lines.append(cleaned)


def _format_rich_leaf(node: dict[str, Any]) -> str:
    kind = node.get("type")
    if kind == "link":
        url = str(node.get("url") or "").strip()
        label = str(node.get("text") or "").strip()
        if url and label and label != url:
            return f"{label} ({url})"
        return url or label

    if kind == "text":
        return str(node.get("text") or "")
    if kind == "user" and node.get("user_id"):
        return f"<@{node['user_id']}>"
    if kind == "channel" and node.get("channel_id"):
        return f"<#{node['channel_id']}>"
    if kind == "emoji" and node.get("name"):
        return f":{node['name']}:"
    return ""


def _collect_rich_text_lines(node: Any, out: list[str]) -> None:
    if isinstance(node, list):
        for item in node:
            _collect_rich_text_lines(item, out)
        return
    if not isinstance(node, dict):
        return

    kind = node.get("type")
    if kind in {"rich_text_section", "rich_text_quote", "rich_text_preformatted"}:
        parts = [
            _format_rich_leaf(el)
            for el in (node.get("elements") or [])
            if isinstance(el, dict)
        ]
        line = "".join(parts).strip()
        if line:
            out.append(line)
        return

    if "elements" in node:
        _collect_rich_text_lines(node["elements"], out)


def _extract_blocks(blocks: Any, lines: list[str], seen: set[str]) -> None:
    if not isinstance(blocks, list):
        return

    for block in blocks:
        if not isinstance(block, dict):
            continue

        btype = block.get("type")
        if btype in {"header", "section"}:
            text_obj = block.get("text")
            if isinstance(text_obj, dict):
                _append_unique_line(lines, seen, text_obj.get("text"))

            for field in block.get("fields") or []:
                if isinstance(field, dict):
                    _append_unique_line(lines, seen, field.get("text"))
        elif btype == "context":
            for elem in block.get("elements") or []:
                if isinstance(elem, dict):
                    _append_unique_line(lines, seen, elem.get("text"))
        elif btype == "rich_text":
            rich_lines: list[str] = []
            _collect_rich_text_lines(block.get("elements"), rich_lines)
            for line in rich_lines:
                _append_unique_line(lines, seen, line)


def _extract_attachments(attachments: Any, lines: list[str], seen: set[str]) -> None:
    if not isinstance(attachments, list):
        return

    for att in attachments:
        if not isinstance(att, dict):
            continue

        _append_unique_line(lines, seen, att.get("pretext"))
        title = str(att.get("title") or "").strip()
        title_link = str(att.get("title_link") or "").strip()
        if title and title_link:
            _append_unique_line(lines, seen, f"{title} ({title_link})")
        elif title:
            _append_unique_line(lines, seen, title)

        _append_unique_line(lines, seen, att.get("text"))
        if not att.get("text"):
            _append_unique_line(lines, seen, att.get("fallback"))
        _extract_blocks(att.get("blocks"), lines, seen)

        for field in att.get("fields") or []:
            if not isinstance(field, dict):
                continue
            f_title = str(field.get("title") or "").strip()
            f_val = str(field.get("value") or "").strip()
            if f_title and f_val:
                _append_unique_line(lines, seen, f"{f_title}: {f_val}")
            elif f_val or f_title:
                _append_unique_line(lines, seen, f_val or f_title)


def extract_slack_message_text(msg: dict[str, Any]) -> str:
    """Extract readable text and links from a Slack message's text, blocks, and attachments."""
    lines: list[str] = []
    seen: set[str] = set()

    _append_unique_line(lines, seen, msg.get("text"))
    _extract_blocks(msg.get("blocks"), lines, seen)
    _extract_attachments(msg.get("attachments"), lines, seen)
    return "\n".join(lines)


def _ts_key(ts: str) -> tuple[int, int]:
    sec, frac = ts.split(".", 1)
    return (int(sec), int(frac))


def _clean_patterns(raw: Any) -> list[str]:
    if not isinstance(raw, list):
        return []
    return [str(p).strip().lower() for p in raw if str(p).strip()]


def _is_top_level_message(msg: dict[str, Any]) -> bool:
    ts = str(msg.get("ts") or "").strip()
    if not SLACK_TS_RE.match(ts):
        return False
    if str(msg.get("subtype") or "") == "thread_broadcast":
        return False
    thread_ts = str(msg.get("thread_ts") or "").strip()
    return not (thread_ts and thread_ts != ts)


def matches_monitor_alert(
    mon_cfg: dict[str, Any], msg: dict[str, Any], *, extra_text: str = ""
) -> bool:
    """Return True when a top-level Slack monitoring message matches configured alert patterns."""
    if not _is_top_level_message(msg):
        return False

    raw_text = str(msg.get("text") or "").strip()
    if raw_text.startswith(REPLY_PREFIX):
        return False

    extracted = extract_slack_message_text(msg)
    combined = extracted if not extra_text else f"{extracted}\n{extra_text}".strip()
    if not combined:
        return False

    lowered = combined.lower()
    for pat in _clean_patterns(mon_cfg.get("exclude_patterns")):
        if pat in lowered:
            return False

    includes = _clean_patterns(mon_cfg.get("include_patterns"))
    return not includes or any(pat in lowered for pat in includes)


def _seed_channel_history(bridge: Bridge, channel: str, sorted_msgs: list[dict[str, Any]]) -> None:
    newest_ts = str(sorted_msgs[-1]["ts"]) if sorted_msgs else EMPTY_WATERMARK
    bridge.store.set_meta(f"monitor_last_ts:{channel}", newest_ts)
    bridge.store.set_meta(f"monitor_seeded:{channel}", "1")
    LOG.info(
        "monitor poller seeded %s with %d existing messages (watermark=%s)",
        channel,
        len(sorted_msgs),
        newest_ts,
    )


def _fetch_enriched_alert(
    bridge: Bridge, channel: str, msg: dict[str, Any], *, require_root: bool = False
) -> tuple[dict[str, Any], str, str]:
    """Fetch full Slack blocks/attachments and any existing thread replies for an alert."""
    ts = str(msg["ts"])
    root_msg = msg
    reply_lines: list[str] = []
    extra_texts: list[str] = []

    try:
        thread_msgs = bridge.composio.fetch_slack_thread(channel, ts, limit=25)
    except Exception as exc:
        if require_root:
            raise
        LOG.exception("monitor thread fetch failed for %s:%s", channel, ts)
        return (
            root_msg,
            extract_slack_message_text(root_msg),
            f"### Existing thread replies\nCould not read thread ({exc}).",
        )

    for m in thread_msgs:
        if not isinstance(m, dict):
            continue
        m_ts = str(m.get("ts") or "")
        if m_ts == ts:
            root_msg = m
            continue

        m_user = m.get("user") or m.get("bot_id") or "unknown"
        m_text = extract_slack_message_text(m)
        if m_text:
            reply_lines.append(f"- [{m_ts}] {m_user}: {truncate_text(m_text, 500)}")
            extra_texts.append(m_text)

    root_text = extract_slack_message_text(root_msg) or extract_slack_message_text(msg)
    sections: list[str] = []
    if reply_lines:
        clipped = reply_lines[-MAX_THREAD_REPLIES:]
        prefix = "...[older replies omitted]\n" if len(reply_lines) > MAX_THREAD_REPLIES else ""
        sections.append(f"### Existing thread replies\n{prefix}" + "\n".join(clipped))

    combined_for_refs = root_text + ("\n" + "\n".join(extra_texts) if extra_texts else "")
    sections.extend(collect_slack_refs(bridge, combined_for_refs))
    return root_msg, root_text, "\n\n".join(sections)


def _relay_monitor_alert(
    bridge: Bridge,
    mon_cfg: dict[str, Any],
    channel: str,
    ch_name: str,
    msg: dict[str, Any],
    *,
    require_root: bool = False,
) -> int:
    ts = str(msg["ts"]).strip()
    item_key = monitor_item_key(channel, ts)
    if bridge.store.has_event(item_key):
        return 0

    root_msg, root_text, extra_context = _fetch_enriched_alert(
        bridge, channel, msg, require_root=require_root
    )
    if not matches_monitor_alert(mon_cfg, root_msg, extra_text=root_text):
        return 0

    slack_cfg = bridge.config.get("slack") or {}
    permalink = slack_permalink(str(slack_cfg.get("workspace_url") or ""), channel, ts)
    summary_line = (str(root_msg.get("text") or "").strip() or root_text).splitlines()[0].strip()[:90]
    headline = f"Monitor {ch_name}: {summary_line}"

    reply_in_thread = bool(mon_cfg.get("reply_in_thread", True))
    if not reply_in_thread:
        bridge.store.set_meta(monitor_private_meta_key(item_key), "1")

    reply_mode = (
        f"Auto-post concise RCA findings to thread `{ts}` in `{channel}` on completion"
        if reply_in_thread
        else "Deliver privately to owner self-DM (thread reply disabled)"
    )

    prompts_dir = str(bridge.prompts_dir())
    role = bridge.swarm_role(SOURCE_SLACK_MONITOR)
    untrusted = wrap_untrusted(
        "#### Alert Message & Blocks",
        truncate_text(root_text, MAX_ALERT_CHARS),
        "",
        truncate_text(extra_context, MAX_ALERT_CHARS) if extra_context else "",
    )

    payload = "\n".join([
        f"- Channel: {ch_name} (`{channel}`, alert thread `{ts}`)",
        f"- Link: {permalink}",
        f"- Delivery: {reply_mode}",
        f"- Prompt template: `{prompts_dir}/slack-monitor.md` "
        f"(spawn with `--source slack_monitor --item-key {item_key} --role {role} --source-url {permalink}`)",
        "- Triage rule: skip or follow up if an active or recent RCA chat already investigates this same ongoing spike.",
        "",
        untrusted,
    ])

    res = enqueue_trigger(
        bridge,
        event_key=item_key,
        source=SOURCE_SLACK_MONITOR,
        item_key=item_key,
        title=headline,
        payload=payload,
    )
    return 1 if res.get("status") in {"sent_to_lead", "queued_for_lead"} else 0


def _fetch_history_since(bridge: Bridge, channel: str, oldest: str | None) -> list[dict[str, Any]]:
    collected: list[dict[str, Any]] = []
    cursor: str | None = None

    for _ in range(MAX_MONITOR_PAGES):
        page, cursor = bridge.composio.fetch_slack_history_page(
            channel, limit=MAX_MONITOR_HISTORY, oldest=oldest, cursor=cursor
        )
        for msg in page:
            ts = msg.get("ts") if isinstance(msg, dict) else None
            if not isinstance(ts, str) or not SLACK_TS_RE.fullmatch(ts):
                raise RuntimeError("Slack history returned a message without a valid timestamp")
            collected.append(msg)

        # Slack returns newest first. Only the initial seed can ignore older pages.
        if not cursor or (oldest is None and collected):
            return sorted(collected, key=lambda m: _ts_key(m["ts"]))

    raise RuntimeError(f"Slack history still has more messages after {MAX_MONITOR_PAGES} pages")


def _poll_channel_once(bridge: Bridge, mon_cfg: dict[str, Any], channel: str) -> int:
    seeded = bridge.store.get_meta(f"monitor_seeded:{channel}") == "1"
    last_ts = bridge.store.get_meta(f"monitor_last_ts:{channel}") or EMPTY_WATERMARK

    try:
        sorted_msgs = _fetch_history_since(bridge, channel, last_ts if seeded else None)
    except Exception:
        LOG.exception("monitor poll failed for channel %s", channel)
        return 0

    if not seeded:
        with bridge.ingest_lock:
            if bridge.store.get_meta(f"monitor_seeded:{channel}") != "1":
                _seed_channel_history(bridge, channel, sorted_msgs)
        return 0

    last_key = _ts_key(last_ts)
    unseen = [m for m in sorted_msgs if _ts_key(str(m["ts"])) > last_key]
    if not unseen:
        return 0

    ch_name: str | None = None
    count = 0
    all_settled = True
    settled_ts = last_ts

    for msg in unseen:
        ts = str(msg["ts"]).strip()
        needs_block_lookup = (
            _is_top_level_message(msg)
            and not str(msg.get("text") or "").strip()
            and bool(msg.get("bot_id"))
        )

        if not needs_block_lookup and not matches_monitor_alert(mon_cfg, msg):
            if all_settled:
                settled_ts = ts
            continue

        item_key = monitor_item_key(channel, ts)
        fail_key = f"monitor:{channel}:{ts}"

        try:
            if ch_name is None:
                ch_name = bridge.composio.fetch_slack_channel_name(channel)
            with bridge.ingest_lock:
                count += _relay_monitor_alert(
                    bridge, mon_cfg, channel, ch_name, msg, require_root=needs_block_lookup
                )
            bridge.clear_failure(fail_key)
            if all_settled:
                settled_ts = ts
        except Exception:
            fails = bridge.record_failure(fail_key)
            LOG.exception("monitor intake failed (%d/%d) for %s:%s", fails, MAX_INTAKE_ATTEMPTS, channel, ts)
            if fails < MAX_INTAKE_ATTEMPTS:
                all_settled = False
            else:
                bridge.store.record_event(f"{item_key}:failed", SOURCE_SLACK_MONITOR, "intake_failed")
                bridge.clear_failure(fail_key)
                if all_settled:
                    settled_ts = ts

    if settled_ts != last_ts:
        bridge.store.set_meta(f"monitor_last_ts:{channel}", settled_ts)
    return count


def run_monitor_poll_once(bridge: Bridge) -> int:
    bridge.reload_config_if_changed()
    mon_cfg = bridge.config.get("monitor") or {}
    if not mon_cfg.get("enabled"):
        return 0

    channels = [
        str(ch).strip()
        for ch in (mon_cfg.get("channel_ids") or [])
        if MONITOR_CHANNEL_RE.match(str(ch).strip())
    ][:MAX_MONITOR_CHANNELS]
    if not channels or bridge.is_paused():
        return 0

    return sum(_poll_channel_once(bridge, mon_cfg, ch) for ch in channels)
