"""Deterministic Slack and Linear intake handlers for the Swarm Flow bridge."""

from __future__ import annotations

import logging
from collections.abc import Callable
from typing import TYPE_CHECKING, Any

from flow_clients import (
    REPLY_PREFIX,
    SOURCE_LINEAR,
    SOURCE_SLACK_MENTION,
    extract_references,
    message_mentions_owner,
    sanitize_untrusted,
    slack_permalink,
    truncate_text,
    wrap_untrusted,
)
from flow_rules import DispatchPayload, enqueue_dispatch, pump_dispatch_queue_once
from flow_store import iso_utc

if TYPE_CHECKING:
    from bridge import Bridge

IGNORED_LINEAR_STATE_TYPES = frozenset({"completed", "canceled", "cancelled"})
MAX_INTAKE_ATTEMPTS = 3

LOG = logging.getLogger("flow-composio-bridge")


def format_slack_messages(
    messages: list[dict[str, Any]],
    label: str,
    *,
    limit: int,
    text_of: Callable[[dict[str, Any]], str],
    newer_omitted: bool,
) -> tuple[str, str]:
    """Keep the full text for reference lookup even when the prompt clips messages."""

    lines: list[str] = []
    raw_texts: list[str] = []
    for msg in messages:
        text = text_of(msg)
        if text:
            user = msg.get("user") or msg.get("bot_id") or "unknown"
            lines.append(f"- [{msg.get('ts') or ''}] {user}: {truncate_text(text, 500)}")
            raw_texts.append(text)

    if not lines and not newer_omitted:
        return "", ""

    section = [f"### {label}"]
    if newer_omitted:
        section.append("...[newer replies omitted]")
    if len(lines) > limit:
        section.append("...[older messages omitted]")
    section.extend(lines[-limit:])
    return "\n".join(section), "\n".join(raw_texts)


def _collect_slack_messages(
    bridge: Bridge, channel: str, ts: str, thread_ts: str
) -> tuple[str, str]:
    try:
        if thread_ts and thread_ts != ts:
            msgs, cursor = bridge.composio.fetch_slack_thread_page(channel, thread_ts)
            label = "Slack thread messages"
        else:
            msgs = list(reversed(bridge.composio.fetch_slack_history(channel, limit=8)))
            cursor = None
            label = "Recent channel messages"

        section, raw = format_slack_messages(
            msgs, label, limit=20,
            text_of=lambda msg: str(msg.get("text") or "").strip(),
            newer_omitted=bool(cursor),
        )
        return section, raw if thread_ts and thread_ts != ts else ""
    except Exception as exc:
        LOG.exception("slack context fetch failed")
        return f"### Slack context\nCould not read Slack history ({exc}).", ""


def _collect_linear_refs(bridge: Bridge, linear_keys: list[str]) -> str:
    if not linear_keys or not bool((bridge.config.get("linear") or {}).get("enabled", False)):
        return ""

    lin_lines: list[str] = []
    for key in linear_keys:
        try:
            iss = bridge.composio.fetch_linear_issue_by_key(key)
            if iss:
                state = (iss.get("state") or {}).get("name") or ""
                desc = truncate_text(str(iss.get("description") or "").strip(), 500)
                lin_lines.append(
                    f"- `{iss.get('identifier')}` ({state}): {iss.get('title')} — {iss.get('url')}\n  {desc}"
                )
        except Exception as exc:
            LOG.exception("linear context fetch failed for %s", key)
            lin_lines.append(f"- `{key}`: could not read Linear issue ({exc})")

    return "### Referenced Linear issues\n" + "\n".join(lin_lines) if lin_lines else ""


def _collect_pr_refs(bridge: Bridge, pr_nums: list[int]) -> str:
    if not pr_nums or not bridge.repo():
        return ""

    pr_lines: list[str] = []
    for num in pr_nums:
        pr, err = bridge.github.view_pr(num)
        if pr:
            author = (pr.get("author") or {}).get("login") or ""
            body_snip = truncate_text(str(pr.get("body") or "").strip(), 500)
            pr_lines.append(
                f"- PR #{pr.get('number')} ({pr.get('state')}, by @{author}): "
                f"{pr.get('title')} — {pr.get('url')}\n  {body_snip}"
            )
        elif err:
            pr_lines.append(f"- PR #{num}: could not read PR ({err})")

    return "### Referenced GitHub PRs\n" + "\n".join(pr_lines) if pr_lines else ""


def collect_slack_refs(bridge: Bridge, text: str) -> list[str]:
    linear_keys, pr_nums = extract_references(text, repo=bridge.repo())
    sections: list[str] = []

    lin_section = _collect_linear_refs(bridge, linear_keys)
    if lin_section:
        sections.append(lin_section)

    pr_section = _collect_pr_refs(bridge, pr_nums)
    if pr_section:
        sections.append(pr_section)

    return sections


def enrich_slack_context(
    bridge: Bridge, channel: str, ts: str, thread_ts: str, text: str
) -> tuple[str, str, list[str], list[int]]:
    ch_name = bridge.composio.fetch_slack_channel_name(channel)
    sections: list[str] = []

    msg_section, extra_text = _collect_slack_messages(bridge, channel, ts, thread_ts)
    if msg_section:
        sections.append(msg_section)

    combined_text = text + ("\n" + extra_text if extra_text else "")
    linear_keys, pr_nums = extract_references(combined_text, repo=bridge.repo())

    lin_section = _collect_linear_refs(bridge, linear_keys)
    if lin_section:
        sections.append(lin_section)

    pr_section = _collect_pr_refs(bridge, pr_nums)
    if pr_section:
        sections.append(pr_section)

    return ch_name, "\n\n".join(sections), linear_keys, pr_nums


def _filter_slack_mention(cfg: dict[str, Any], data: dict[str, Any]) -> tuple[str | None, dict[str, str]]:
    channel = str(data.get("channel") or data.get("channel_id") or "")
    user = str(data.get("user") or data.get("user_id") or "")
    team = str(data.get("team") or data.get("team_id") or data.get("user_team") or "")
    ts = str(data.get("ts") or data.get("event_ts") or "")
    thread_ts = str(data.get("thread_ts") or ts)
    text = str(data.get("text") or "").strip()

    if not channel or channel.startswith("D") or channel in set(cfg.get("ignore_channels") or []):
        return "channel ignored", {}
    allowlist = cfg.get("channel_allowlist") or []
    if allowlist and channel not in allowlist:
        return "channel not in allowlist", {}
    if cfg.get("team_id") and team and team != cfg["team_id"]:
        return "external Slack team rejected", {}
    if data.get("bot_id") or data.get("subtype"):
        return "bot or subtype message", {}
    if cfg.get("ignore_own_messages") and cfg.get("user_id") and user == cfg["user_id"]:
        return "own message ignored", {}
    if not ts or not text or text.startswith(REPLY_PREFIX):
        return "empty or bridge message", {}
    if not message_mentions_owner(text, str(cfg.get("user_id") or ""), cfg.get("mention_names") or []):
        return "does not mention owner", {}

    return None, {"channel": channel, "user": user, "ts": ts, "thread_ts": thread_ts, "text": text}


def handle_slack_mention(
    bridge: Bridge,
    data: dict[str, Any],
    *,
    now_unix_secs: float | None = None,
) -> dict[str, Any]:
    cfg = bridge.config.get("slack") or {}
    if not cfg.get("enabled"):
        return {"status": "ignored", "reason": "slack disabled"}

    reason, fields = _filter_slack_mention(cfg, data)
    if reason:
        return {"status": "filtered", "reason": reason}

    channel, user, ts = fields["channel"], fields["user"], fields["ts"]
    thread_ts, text = fields["thread_ts"], fields["text"]
    event_key = bridge.scoped_key(f"{SOURCE_SLACK_MENTION}:{channel}:{ts}")
    if bridge.store.has_event(event_key):
        return {"status": "duplicate", "event_key": event_key}
    if bridge.is_paused(reload=False):
        bridge.store.record_event(event_key, SOURCE_SLACK_MENTION, "ignored_paused")
        return {"status": "ignored_paused", "event_key": event_key}

    ch_name, enriched, linear_keys, pr_nums = enrich_slack_context(bridge, channel, ts, thread_ts, text)
    permalink = slack_permalink(str(cfg.get("workspace_url") or ""), channel, ts)
    item_key = bridge.scoped_key(f"{SOURCE_SLACK_MENTION}:{channel}:{thread_ts}")
    headline = f"Slack {ch_name}: {text.splitlines()[0].strip()[:90]}"
    clipped_text = truncate_text(text, 4000)
    clipped_enriched = truncate_text(enriched, 8000) if enriched else ""

    prompt_vars = {
        "repo": bridge.repo() or bridge.repo_name(),
        "repo_name": bridge.repo_name(),
        "base_branch": bridge.base_branch(),
        "owner_label": bridge.owner_label(),
        "channel_name": ch_name,
        "channel_id": channel,
        "thread_ts": thread_ts,
        "permalink": permalink,
        "author_user_id": user,
        "mention_text": sanitize_untrusted(clipped_text),
        "collected_context": sanitize_untrusted(clipped_enriched),
    }

    followup_text = "\n".join([
        f"New Slack mention in {ch_name} (`{channel}`, thread `{thread_ts}`): {permalink}",
        f"- Author user ID: `{user}`",
        "",
        "Handle this update in the context of this existing chat and keep your usual final output sections.",
        "",
        wrap_untrusted("#### Mention Message", clipped_text, "", clipped_enriched),
    ])

    payload: DispatchPayload = {
        "role": bridge.swarm_role(SOURCE_SLACK_MENTION),
        "prompt_template": "slack-mention.md",
        "prompt_vars": prompt_vars,
        "followup_text": followup_text,
        "source_url": permalink,
        "pr_number": None,
        "head_oid": "",
        "related_prs": pr_nums,
        "related_linear_keys": linear_keys,
    }

    return enqueue_dispatch(
        bridge,
        event_key=event_key,
        source=SOURCE_SLACK_MENTION,
        item_key=item_key,
        title=headline,
        payload=payload,
        debounce_secs=0,
        pump_immediately=True,
        now_unix_secs=now_unix_secs,
    )


def _extract_linear_label_ids(issue: dict[str, Any]) -> set[str]:
    label_ids: set[str] = {str(lid) for lid in (issue.get("labelIds") or [])}
    labels_raw = issue.get("labels")
    if isinstance(labels_raw, dict):
        labels_raw = labels_raw.get("nodes") or []
    if isinstance(labels_raw, list):
        for lbl in labels_raw:
            if isinstance(lbl, dict) and lbl.get("id"):
                label_ids.add(str(lbl["id"]))
    return label_ids


def handle_linear_issue(
    bridge: Bridge,
    data: dict[str, Any],
    delivery_id: str = "",
    *,
    pump_immediately: bool = True,
    now_unix_secs: float | None = None,
) -> dict[str, Any]:
    cfg = bridge.config.get("linear") or {}
    if not cfg.get("enabled"):
        return {"status": "ignored", "reason": "linear disabled"}

    issue = data.get("data") if isinstance(data.get("data"), dict) else data
    issue_id = str(issue.get("id") or "")
    team_id = str(issue.get("teamId") or (issue.get("team") or {}).get("id") or "")
    if not issue_id or team_id != cfg.get("team_id"):
        return {"status": "filtered", "reason": "team not allowlisted"}

    state_type = str((issue.get("state") or {}).get("type") or "").lower()
    if state_type in IGNORED_LINEAR_STATE_TYPES:
        return {"status": "filtered", "reason": f"state {state_type} ignored"}
    if cfg.get("label_id") not in _extract_linear_label_ids(issue):
        return {"status": "filtered", "reason": "trigger label absent"}

    updated = str(issue.get("updatedAt") or delivery_id or "poll")
    item_key = bridge.scoped_key(f"{SOURCE_LINEAR}:{issue_id}")
    event_key = bridge.scoped_key(f"{SOURCE_LINEAR}:{issue_id}:{updated}")
    if bridge.store.has_event(event_key):
        return {"status": "duplicate", "event_key": event_key}
    if bridge.is_paused(reload=False):
        bridge.store.record_event(event_key, SOURCE_LINEAR, "ignored_paused")
        return {"status": "ignored_paused", "event_key": event_key}

    lin_key = str(issue.get("identifier") or issue_id[:8])
    lin_title = str(issue.get("title") or "Untitled Linear issue").strip()
    lin_desc = truncate_text(str(issue.get("description") or "(no description)").strip(), 3000)
    lin_url = str(data.get("url") or issue.get("url") or "")
    headline = f"[{lin_key}] {lin_title[:90]}"

    prompt_vars = {
        "repo": bridge.repo() or bridge.repo_name(),
        "repo_name": bridge.repo_name(),
        "base_branch": bridge.base_branch(),
        "owner_label": bridge.owner_label(),
        "linear_key": lin_key,
        "linear_url": lin_url or "n/a",
        "linear_title": sanitize_untrusted(lin_title),
        "linear_description": sanitize_untrusted(lin_desc),
    }

    followup_text = "\n".join([
        f"Linear ticket `{lin_key}` updated ({lin_url or 'n/a'}, updated `{updated}`).",
        "",
        "Review the updated title/description below and incorporate any changes into this chat's work.",
        "",
        wrap_untrusted("#### Title", lin_title, "", "#### Description", lin_desc),
    ])

    payload: DispatchPayload = {
        "role": bridge.swarm_role(SOURCE_LINEAR),
        "prompt_template": "linear-task.md",
        "prompt_vars": prompt_vars,
        "followup_text": followup_text,
        "source_url": lin_url,
        "pr_number": None,
        "head_oid": "",
        "related_prs": [],
        "related_linear_keys": [],
    }

    return enqueue_dispatch(
        bridge,
        event_key=event_key,
        source=SOURCE_LINEAR,
        item_key=item_key,
        title=headline,
        payload=payload,
        debounce_secs=0,
        pump_immediately=pump_immediately,
        now_unix_secs=now_unix_secs,
    )


def run_linear_poll_once(bridge: Bridge, now_unix_secs: float | None = None) -> int:
    bridge.reload_config_if_changed()
    poll_config = bridge.config
    workspace = (bridge.project_cwd(), bridge.repo())
    linear_cfg = poll_config.get("linear") or {}

    def stale() -> bool:
        return bridge.is_paused() or bridge.config is not poll_config or workspace != (bridge.project_cwd(), bridge.repo())

    if not linear_cfg.get("enabled") or not linear_cfg.get("team_id") or not linear_cfg.get("label_id"):
        return 0
    if stale():
        return 0

    after = bridge.store.get_meta("linear_last_poll_iso") or iso_utc()
    now_iso = iso_utc()

    try:
        issues, truncated = bridge.composio.fetch_linear_labeled_issues(
            linear_cfg["team_id"], linear_cfg["label_id"], after
        )
    except Exception:
        LOG.exception("linear poll failed")
        return 0

    count = 0
    all_settled = True

    for issue in issues:
        issue_id = str(issue.get("id") or "")
        fail_key = f"linear:{issue_id}"
        try:
            with bridge.ingest_lock:
                if stale():
                    return count
                res = handle_linear_issue(
                    bridge,
                    issue,
                    delivery_id="poll",
                    pump_immediately=False,
                    now_unix_secs=now_unix_secs,
                )

            bridge.clear_failure(fail_key)
            if res.get("status") in {"queued", "debouncing", "dispatched"}:
                count += 1
        except Exception:
            fails = bridge.record_failure(fail_key)
            LOG.exception("linear intake failed (%d/%d) for %s", fails, MAX_INTAKE_ATTEMPTS, issue_id)
            if fails < MAX_INTAKE_ATTEMPTS:
                all_settled = False
            else:
                bridge.store.record_event(f"{SOURCE_LINEAR}:{issue_id}:failed", SOURCE_LINEAR, "intake_failed")

    if all_settled and not truncated:
        with bridge.ingest_lock:
            if not stale():
                bridge.store.set_meta("linear_last_poll_iso", now_iso)
    elif all_settled and truncated:
        LOG.warning("linear poll hit page cap (%d issues); holding watermark at %s", len(issues), after)

    if count > 0:
        pump_dispatch_queue_once(bridge, now_unix_secs=now_unix_secs)
    return count
