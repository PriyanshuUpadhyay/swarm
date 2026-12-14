"""Slack monitoring-channel alert poller relaying matching spikes to the persistent Flow Lead."""

from __future__ import annotations

import logging
import re
from decimal import Decimal
from typing import TYPE_CHECKING, Any

from flow_clients import (
    REPLY_PREFIX,
    SOURCE_SLACK_MONITOR,
    fresh_config,
    slack_permalink,
    truncate_text,
    wrap_untrusted,
)
from flow_intake import MAX_INTAKE_ATTEMPTS, collect_slack_refs, format_slack_messages
from flow_lead import enqueue_trigger
from flow_slack import extract_slack_message_text

if TYPE_CHECKING:
    from bridge import Bridge

MAX_MONITOR_CHANNELS = 10
MAX_MONITOR_HISTORY = 20
MAX_MONITOR_PAGES = 5
MAX_THREAD_REPLIES = 15
MAX_ALERT_CHARS = 6000
EMPTY_WATERMARK = "0.0"
SLACK_TS_TICK = Decimal("0.000001")

MONITOR_CHANNEL_RE = re.compile(r"^C[A-Z0-9]{1,31}$")
SLACK_TS_RE = re.compile(r"^\d+\.\d+$")

LOG = logging.getLogger("flow-composio-bridge")


def monitor_channels(mon_cfg: dict[str, Any]) -> list[str]:
    channel_ids = mon_cfg.get("channel_ids")
    if not isinstance(channel_ids, list):
        return []
    channels = (str(ch).strip() for ch in channel_ids)
    return [ch for ch in channels if MONITOR_CHANNEL_RE.fullmatch(ch)][:MAX_MONITOR_CHANNELS]


def monitor_reply_in_thread(mon_cfg: dict[str, Any]) -> bool:
    return mon_cfg.get("reply_in_thread", True) is True


def monitor_last_ts_key(channel: str) -> str:
    return f"monitor_last_ts:{channel}"


def monitor_backfill_key(channel: str) -> str:
    return f"monitor_backfill:{channel}"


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


def _clean_patterns(raw: Any) -> list[str]:
    if not isinstance(raw, list):
        return []
    return [str(p).strip().lower() for p in raw if str(p).strip()]


def _is_alert_root(msg: dict[str, Any]) -> bool:
    if msg.get("subtype") == "thread_broadcast":
        return False
    if str(msg.get("text") or "").strip().startswith(REPLY_PREFIX):
        return False
    thread_ts = msg.get("thread_ts")
    return not thread_ts or thread_ts == msg["ts"]


def matches_monitor_alert(mon_cfg: dict[str, Any], text: str) -> bool:
    if not text:
        return False

    lowered = text.lower()
    for pat in _clean_patterns(mon_cfg.get("exclude_patterns")):
        if pat in lowered:
            return False

    includes = _clean_patterns(mon_cfg.get("include_patterns"))
    return not includes or any(pat in lowered for pat in includes)


def _seed_channel_history(bridge: Bridge, channel: str, sorted_msgs: list[dict[str, Any]]) -> None:
    newest_ts = sorted_msgs[-1]["ts"] if sorted_msgs else EMPTY_WATERMARK
    bridge.store.set_meta(monitor_last_ts_key(channel), newest_ts)
    LOG.info(
        "monitor poller seeded %s with %d existing messages (watermark=%s)",
        channel,
        len(sorted_msgs),
        newest_ts,
    )


def _fetch_enriched_alert(
    bridge: Bridge, channel: str, msg: dict[str, Any], *, require_root: bool
) -> tuple[dict[str, Any], str, str]:
    """Return the full root, formatted thread context and raw reply text for references."""
    ts = msg["ts"]
    try:
        messages, cursor = bridge.composio.fetch_slack_thread_page(channel, ts)
        root = next((m for m in messages if m.get("ts") == ts), None)
        if root is None:
            raise RuntimeError(f"Slack thread did not include its root {ts}")
    except Exception as exc:
        if require_root:
            raise
        LOG.exception("monitor thread fetch failed for %s:%s", channel, ts)
        return msg, f"### Existing thread replies\nCould not read thread ({exc}).", ""

    context, raw = format_slack_messages(
        [m for m in messages if m.get("ts") != ts],
        "Existing thread replies",
        limit=MAX_THREAD_REPLIES,
        text_of=extract_slack_message_text,
        newer_omitted=bool(cursor),
    )
    return root, context, raw


def _relay_monitor_alert(
    bridge: Bridge,
    mon_cfg: dict[str, Any],
    channel: str,
    ch_name: str,
    msg: dict[str, Any],
    *,
    require_root: bool,
) -> int | None:
    """Return the relay count, or None to hold the batch until intake is authorized."""
    ts = msg["ts"]
    item_key = monitor_item_key(channel, ts)
    if bridge.store.has_event(item_key) or bridge.store.has_event(f"{item_key}:failed"):
        return 0

    root_msg, context, replies = _fetch_enriched_alert(
        bridge, channel, msg, require_root=require_root
    )
    root_text = extract_slack_message_text(root_msg) or extract_slack_message_text(msg)
    if not _is_alert_root(root_msg) or not matches_monitor_alert(mon_cfg, root_text):
        return 0

    refs = collect_slack_refs(bridge, f"{root_text}\n{replies}")
    extra_context = "\n\n".join(section for section in [context, *refs] if section)

    # Thread and reference reads may outlive the settings that started this poll.
    try:
        cfg = fresh_config(bridge)
    except (OSError, ValueError):
        LOG.exception("monitor settings unreadable; holding intake for %s", channel)
        cfg = {}

    current = cfg.get("monitor") or {}
    allowed = current.get("enabled") is True and channel in monitor_channels(current)
    private_key = monitor_private_meta_key(item_key)
    reply_in_thread = (
        allowed
        and monitor_reply_in_thread(mon_cfg)
        and monitor_reply_in_thread(current)
        and bridge.store.get_meta(private_key) != "1"
    )
    if not reply_in_thread:
        bridge.store.set_meta(private_key, "1")
    if not allowed:
        return None
    if not matches_monitor_alert(current, root_text):
        return 0

    slack_cfg = cfg.get("slack") or {}
    permalink = slack_permalink(str(slack_cfg.get("workspace_url") or ""), channel, ts)
    summary_line = (str(root_msg.get("text") or "").strip() or root_text).splitlines()[0].strip()[:90]
    headline = f"Monitor {ch_name}: {summary_line}"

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
        f"(spawn with `--source {SOURCE_SLACK_MONITOR} --item-key {item_key} "
        f"--role {role} --source-url {permalink}`)",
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


def _fetch_history_since(
    bridge: Bridge, channel: str, oldest: str | None, latest: str | None
) -> tuple[list[dict[str, Any]], bool]:
    collected: list[dict[str, Any]] = []
    cursors: set[str] = set()
    cursor: str | None = None
    lower = Decimal(oldest) if oldest else None
    upper = Decimal(latest) if latest else None

    for _ in range(MAX_MONITOR_PAGES):
        page, cursor = bridge.composio.fetch_slack_history_page(
            channel, limit=MAX_MONITOR_HISTORY, oldest=oldest, latest=latest, cursor=cursor
        )
        if len(page) > MAX_MONITOR_HISTORY:
            raise RuntimeError("Slack history exceeded the requested page size")

        for msg in page:
            ts = msg.get("ts")
            if not isinstance(ts, str) or not SLACK_TS_RE.fullmatch(ts):
                raise RuntimeError("Slack history returned a message without a valid timestamp")
            key = Decimal(ts)
            if upper is not None and key >= upper:
                raise RuntimeError("Slack history did not respect the exclusive latest timestamp")
            if lower is None or key > lower:
                collected.append(msg)

        # Slack returns newest first. Only the initial seed can ignore older pages.
        if not cursor or (oldest is None and collected):
            break
        if cursor in cursors:
            raise RuntimeError("Slack history repeated a pagination cursor")
        cursors.add(cursor)

    if cursor and not collected:
        raise RuntimeError("Slack history returned no timestamp to resume from")
    return sorted(collected, key=lambda msg: Decimal(msg["ts"])), bool(cursor)


def _relay_batch(
    bridge: Bridge, mon_cfg: dict[str, Any], channel: str, messages: list[dict[str, Any]]
) -> tuple[int, int]:
    """Return the number relayed and the size of the contiguous settled prefix."""
    ch_name: str | None = None
    count = 0
    settled = len(messages)

    for index, msg in enumerate(messages):
        if not _is_alert_root(msg):
            continue

        # History can contain only a bot's fallback text, not its matching blocks.
        text = extract_slack_message_text(msg)
        require_root = not matches_monitor_alert(mon_cfg, text)
        if require_root:
            is_bot = msg.get("bot_id") or msg.get("subtype") == "bot_message"
            if not is_bot or (text and (msg.get("blocks") or msg.get("attachments"))):
                continue

        ts = msg["ts"]
        fail_key = f"monitor:{channel}:{ts}"
        try:
            if ch_name is None:
                ch_name = bridge.composio.fetch_slack_channel_name(channel)
            with bridge.ingest_lock:
                relayed = _relay_monitor_alert(
                    bridge, mon_cfg, channel, ch_name, msg, require_root=require_root
                )
            if relayed is None:
                # A settings failure is not an alert failure. Keep the window for the next poll.
                return count, min(settled, index)
            count += relayed
            bridge.clear_failure(fail_key)

        except Exception:
            fails = bridge.record_failure(fail_key)
            LOG.exception("monitor intake failed (%d/%d) for %s:%s", fails, MAX_INTAKE_ATTEMPTS, channel, ts)

            if fails < MAX_INTAKE_ATTEMPTS:
                settled = min(settled, index)
            else:
                item_key = monitor_item_key(channel, ts)
                bridge.store.record_event(f"{item_key}:failed", SOURCE_SLACK_MONITOR, "intake_failed")
                bridge.clear_failure(fail_key)

    return count, settled


def _poll_channel_once(bridge: Bridge, mon_cfg: dict[str, Any], channel: str) -> int:
    last_ts_key = monitor_last_ts_key(channel)
    last_ts = bridge.store.get_meta(last_ts_key)
    batch_key = monitor_backfill_key(channel)
    pending = bridge.store.get_meta(batch_key)
    fail_key = f"monitor_history:{channel}"

    try:
        # Save both ends together. Cursors can expire between polls; latest is exclusive.
        latest, ceiling = pending.split(":") if pending else (None, None)
        messages, more = _fetch_history_since(bridge, channel, last_ts, latest)
        bridge.clear_failure(fail_key)
    except Exception:
        fails = bridge.record_failure(fail_key)
        LOG.exception("monitor history read failed for channel %s (attempt %d)", channel, fails)

        # A failed read cannot identify a safe new watermark. Report the failure
        # once per gap, then let the next scheduled poll try the same window.
        if fails == MAX_INTAKE_ATTEMPTS:
            key = f"{fail_key}:{last_ts or 'seed'}:{pending or 'head'}:failed"
            bridge.store.record_event(key, SOURCE_SLACK_MONITOR, "intake_failed")
        return 0

    if last_ts is None:
        _seed_channel_history(bridge, channel, messages)
        return 0

    count, settled = _relay_batch(bridge, mon_cfg, channel, messages)
    if not pending and settled < len(messages):
        # Pin retries before new arrivals can displace the batch. Slack's latest
        # is exclusive, so add one microsecond to include the newest message.
        ceiling = messages[-1]["ts"]
        latest = str(Decimal(ceiling) + SLACK_TS_TICK)
        bridge.store.set_meta(batch_key, f"{latest}:{ceiling}")

    if more:
        # A gap below this batch precludes advancing last_ts. Only narrow the
        # remaining window after all messages in this batch have settled.
        if settled == len(messages):
            latest = messages[0]["ts"]
            ceiling = ceiling or messages[-1]["ts"]
            bridge.store.set_meta(batch_key, f"{latest}:{ceiling}")
        return count

    if pending and settled == len(messages):
        # Clearing first makes an interrupted commit a deduplicated replay,
        # never a skipped alert. New arrivals above ceiling wait for next poll.
        bridge.store.delete_meta(batch_key)
        bridge.store.set_meta(last_ts_key, ceiling)
    elif settled:
        bridge.store.set_meta(last_ts_key, messages[settled - 1]["ts"])
    return count


def run_monitor_poll_once(bridge: Bridge) -> int:
    bridge.reload_config_if_changed()
    mon_cfg = bridge.config.get("monitor") or {}
    if not mon_cfg.get("enabled"):
        return 0

    channels = monitor_channels(mon_cfg)
    if not channels or bridge.is_paused():
        return 0

    return sum(_poll_channel_once(bridge, mon_cfg, ch) for ch in channels)
