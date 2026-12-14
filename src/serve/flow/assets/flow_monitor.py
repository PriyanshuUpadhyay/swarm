"""Slack monitoring-channel alert poller relaying matching spikes to the persistent Flow Lead."""

from __future__ import annotations

import html
import logging
import pathlib
import re
from typing import TYPE_CHECKING, Any

from flow_clients import (
    REPLY_PREFIX,
    SOURCE_SLACK_MONITOR,
    extract_references,
    slack_permalink,
    truncate_text,
    wrap_untrusted,
)
from flow_intake import _collect_linear_refs, _collect_pr_refs
from flow_lead import enqueue_trigger

if TYPE_CHECKING:
    from bridge import Bridge

MAX_MONITOR_HISTORY = 20
MAX_INTAKE_ATTEMPTS = 3
MONITOR_CHANNEL_RE = re.compile(r"^[CG][A-Z0-9]{1,31}$")
SLACK_TS_RE = re.compile(r"^\d+\.\d+$")

LOG = logging.getLogger("flow-composio-bridge")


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


def _collect_rich_text_parts(node: Any, out: list[str]) -> None:
    if isinstance(node, list):
        for item in node:
            _collect_rich_text_parts(item, out)
        return
    if not isinstance(node, dict):
        return

    kind = node.get("type")
    if kind == "link":
        url = str(node.get("url") or "").strip()
        label = str(node.get("text") or "").strip()
        if url and label and label != url:
            out.append(f"{label} ({url})")
        elif url or label:
            out.append(url or label)
        return
    if kind == "text":
        val = str(node.get("text") or "")
        if val:
            out.append(val)
        return
    if "elements" in node:
        _collect_rich_text_parts(node["elements"], out)


def extract_slack_message_text(msg: dict[str, Any]) -> str:
    """Extract readable text and links from a Slack message's text, blocks, and attachments."""
    lines: list[str] = []
    seen: set[str] = set()

    _append_unique_line(lines, seen, msg.get("text"))

    blocks = msg.get("blocks")
    if isinstance(blocks, list):
        for block in blocks:
            if not isinstance(block, dict):
                continue
            btype = block.get("type")
            if btype in {"header", "section"}:
                text_obj = block.get("text")
                if isinstance(text_obj, dict):
                    _append_unique_line(lines, seen, text_obj.get("text"))
                fields = block.get("fields")
                if isinstance(fields, list):
                    for field in fields:
                        if isinstance(field, dict):
                            _append_unique_line(lines, seen, field.get("text"))
            elif btype == "context":
                elems = block.get("elements")
                if isinstance(elems, list):
                    for elem in elems:
                        if isinstance(elem, dict):
                            _append_unique_line(lines, seen, elem.get("text"))
            elif btype == "rich_text":
                parts: list[str] = []
                _collect_rich_text_parts(block.get("elements"), parts)
                _append_unique_line(lines, seen, "".join(parts))

    attachments = msg.get("attachments")
    if isinstance(attachments, list):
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
            fields = att.get("fields")
            if isinstance(fields, list):
                for field in fields:
                    if not isinstance(field, dict):
                        continue
                    f_title = str(field.get("title") or "").strip()
                    f_val = str(field.get("value") or "").strip()
                    if f_title and f_val:
                        _append_unique_line(lines, seen, f"{f_title}: {f_val}")
                    elif f_val or f_title:
                        _append_unique_line(lines, seen, f_val or f_title)

    return "\n".join(lines)


def _ts_key(ts: str) -> tuple[int, int]:
    if not ts or not SLACK_TS_RE.match(ts):
        return (0, 0)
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
    if thread_ts and thread_ts != ts:
        return False
    return True


def matches_monitor_alert(
    mon_cfg: dict[str, Any], msg: dict[str, Any], *, extra_text: str = ""
) -> tuple[bool, str]:
    """Check whether a top-level Slack monitoring message matches configured alert patterns."""
    if not _is_top_level_message(msg):
        return False, "not a top-level message"

    raw_text = str(msg.get("text") or "").strip()
    if raw_text.startswith(REPLY_PREFIX):
        return False, "bridge message"

    extracted = extract_slack_message_text(msg)
    combined = extracted if not extra_text else f"{extracted}\n{extra_text}".strip()
    if not combined:
        return False, "empty message"

    lowered = combined.lower()
    for pat in _clean_patterns(mon_cfg.get("exclude_patterns")):
        if pat in lowered:
            return False, f"excluded pattern ({pat})"

    includes = _clean_patterns(mon_cfg.get("include_patterns"))
    if includes and not any(pat in lowered for pat in includes):
        return False, "no include pattern matched"

    return True, ""


def _seed_channel_history(bridge: Bridge, channel: str, sorted_msgs: list[dict[str, Any]]) -> None:
    newest_ts = str(sorted_msgs[-1].get("ts") or "0.0") if sorted_msgs else "0.0"
    bridge.store.set_meta(f"monitor_last_ts:{channel}", newest_ts)
    bridge.store.set_meta(f"monitor_seeded:{channel}", "1")
    LOG.info("monitor poller seeded %s with %d existing messages (watermark=%s)", channel, len(sorted_msgs), newest_ts)


def _fetch_enriched_alert(
    bridge: Bridge, channel: str, msg: dict[str, Any]
) -> tuple[dict[str, Any], str, str]:
    """Fetch full Slack blocks/attachments and any existing thread replies for an alert."""
    ts = str(msg.get("ts") or "")
    root_msg = msg
    reply_lines: list[str] = []
    extra_texts: list[str] = []

    try:
        thread_msgs = bridge.composio.fetch_slack_thread(channel, ts, limit=25)
    except Exception as exc:
        LOG.exception("monitor thread fetch failed for %s:%s", channel, ts)
        return root_msg, extract_slack_message_text(root_msg), f"### Existing thread replies\nCould not read thread ({exc})."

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
        clipped = reply_lines[-15:]
        prefix = "...[older replies omitted]\n" if len(reply_lines) > 15 else ""
        sections.append(f"### Existing thread replies\n{prefix}" + "\n".join(clipped))

    combined_for_refs = root_text + ("\n" + "\n".join(extra_texts) if extra_texts else "")
    linear_keys, pr_nums = extract_references(combined_for_refs, repo=bridge.repo())
    lin_section = _collect_linear_refs(bridge, linear_keys)
    if lin_section:
        sections.append(lin_section)
    pr_section = _collect_pr_refs(bridge, pr_nums)
    if pr_section:
        sections.append(pr_section)

    return root_msg, root_text, "\n\n".join(sections)


def _relay_monitor_alert(
    bridge: Bridge,
    mon_cfg: dict[str, Any],
    channel: str,
    ch_name: str,
    msg: dict[str, Any],
) -> int:
    ts = str(msg.get("ts") or "").strip()
    event_key = f"{SOURCE_SLACK_MONITOR}:{channel}:{ts}"
    if bridge.store.has_event(event_key):
        return 0

    root_msg, root_text, extra_context = _fetch_enriched_alert(bridge, channel, msg)
    matched, _ = matches_monitor_alert(mon_cfg, root_msg, extra_text=root_text)
    if not matched:
        return 0

    slack_cfg = bridge.config.get("slack") or {}
    permalink = slack_permalink(str(slack_cfg.get("workspace_url") or ""), channel, ts)
    item_key = f"{SOURCE_SLACK_MONITOR}:{channel}:{ts}"
    summary_line = (str(root_msg.get("text") or "").strip() or root_text).splitlines()[0].strip()[:90]
    headline = f"Monitor {ch_name}: {summary_line}"
    reply_mode = (
        f"Auto-post concise RCA findings to thread `{ts}` in `{channel}` on completion"
        if mon_cfg.get("reply_in_thread", True)
        else "Deliver privately to owner self-DM (thread reply disabled)"
    )

    prompts_dir = str(
        bridge.config.get("prompts_dir")
        or pathlib.Path(__file__).resolve().parent / "prompts"
    )
    role = bridge.swarm_role(SOURCE_SLACK_MONITOR)
    untrusted = wrap_untrusted(
        "#### Alert Message & Blocks",
        truncate_text(root_text, 6000),
        "",
        truncate_text(extra_context, 6000) if extra_context else "",
    )
    payload = "\n".join([
        f"- Channel: {ch_name} (`{channel}`, alert thread `{ts}`)",
        f"- Link: {permalink}",
        f"- Delivery: {reply_mode}",
        f"- Prompt template: `{prompts_dir}/slack-monitor.md` (spawn with `--source slack_monitor --item-key {item_key} --role {role} --source-url {permalink}`)",
        "- Triage rule: skip or follow up if an active or recent RCA chat already investigates this same ongoing spike.",
        "",
        untrusted,
    ])

    res = enqueue_trigger(
        bridge,
        event_key=event_key,
        source=SOURCE_SLACK_MONITOR,
        item_key=item_key,
        title=headline,
        payload=payload,
    )
    return 1 if res.get("status") in {"sent_to_lead", "queued_for_lead"} else 0


def _poll_channel_once(bridge: Bridge, mon_cfg: dict[str, Any], channel: str) -> int:
    try:
        raw_msgs = bridge.composio.fetch_slack_history(channel, limit=MAX_MONITOR_HISTORY)
    except Exception:
        LOG.exception("monitor poll failed for channel %s", channel)
        return 0

    sorted_msgs = sorted(
        (m for m in raw_msgs if isinstance(m, dict) and SLACK_TS_RE.match(str(m.get("ts") or ""))),
        key=lambda m: _ts_key(str(m.get("ts") or "")),
    )

    with bridge.ingest_lock:
        if bridge.store.get_meta(f"monitor_seeded:{channel}") != "1":
            _seed_channel_history(bridge, channel, sorted_msgs)
            return 0

    last_ts = bridge.store.get_meta(f"monitor_last_ts:{channel}") or "0.0"
    last_key = _ts_key(last_ts)
    unseen = [m for m in sorted_msgs if _ts_key(str(m.get("ts") or "")) > last_key]
    if not unseen:
        return 0

    ch_name: str | None = None
    count = 0
    all_settled = True
    settled_ts = last_ts

    for msg in unseen:
        ts = str(msg.get("ts") or "").strip()
        # Bots that place alert text only inside Slack blocks/attachments have empty `text` in history;
        # let those fall through to full thread fetch instead of dropping them early.
        needs_block_lookup = _is_top_level_message(msg) and not str(msg.get("text") or "").strip() and bool(msg.get("bot_id"))
        if not needs_block_lookup:
            matched, _ = matches_monitor_alert(mon_cfg, msg)
            if not matched:
                if all_settled:
                    settled_ts = ts
                continue

        fail_key = f"monitor:{channel}:{ts}"
        try:
            if ch_name is None:
                ch_name = bridge.composio.fetch_slack_channel_name(channel)
            with bridge.ingest_lock:
                count += _relay_monitor_alert(bridge, mon_cfg, channel, ch_name, msg)
            bridge.clear_failure(fail_key)
            if all_settled:
                settled_ts = ts
        except Exception:
            fails = bridge.record_failure(fail_key)
            LOG.exception("monitor intake failed (%d/%d) for %s:%s", fails, MAX_INTAKE_ATTEMPTS, channel, ts)
            if fails < MAX_INTAKE_ATTEMPTS:
                all_settled = False
            else:
                bridge.store.record_event(
                    f"{SOURCE_SLACK_MONITOR}:{channel}:{ts}:failed",
                    SOURCE_SLACK_MONITOR,
                    "intake_failed",
                )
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
    ]
    if not channels or bridge.is_paused():
        return 0

    return sum(_poll_channel_once(bridge, mon_cfg, ch) for ch in channels)
