"""Slack, Linear, and GitHub intake handlers for the Swarm-native Flow bridge."""

from __future__ import annotations

import logging
import time
from typing import Any

from flow_clients import (
    extract_references,
    message_mentions_owner,
    render_template,
    slack_permalink,
)
from flow_delivery import REPLY_PREFIX

IGNORED_LINEAR_STATE_TYPES = frozenset({"completed", "canceled", "cancelled"})
LOG = logging.getLogger("flow-composio-bridge")


def enrich_slack_context(
    bridge: Any, channel: str, ts: str, thread_ts: str, text: str
) -> tuple[str, str]:
    ch_name = bridge.composio.fetch_slack_channel_name(channel)
    sections: list[str] = []
    combined_text = text

    try:
        if thread_ts and thread_ts != ts:
            msgs = bridge.composio.fetch_slack_thread(channel, thread_ts, limit=25)
            label = "Slack thread messages"
        else:
            msgs = list(reversed(bridge.composio.fetch_slack_history(channel, limit=8)))
            label = "Recent channel messages"
        lines = []
        for m in msgs:
            m_user = m.get("user") or m.get("bot_id") or "unknown"
            m_ts = m.get("ts") or ""
            m_text = str(m.get("text") or "").strip()
            if m_text:
                lines.append(f"- [{m_ts}] {m_user}: {m_text[:500]}")
                combined_text += "\n" + m_text
        if lines:
            sections.append(f"### {label}\n" + "\n".join(lines[-20:]))
    except Exception as exc:
        LOG.warning("slack context fetch failed: %s", exc)

    linear_keys, pr_nums = extract_references(combined_text, repo=bridge._repo())
    if linear_keys and (bridge.config.get("linear") or {}).get("enabled", True):
        lin_lines = []
        for key in linear_keys:
            try:
                iss = bridge.composio.fetch_linear_issue_by_key(key)
                if iss:
                    state = (iss.get("state") or {}).get("name") or ""
                    desc = str(iss.get("description") or "").strip()[:500]
                    lin_lines.append(
                        f"- `{iss.get('identifier')}` ({state}): {iss.get('title')} — {iss.get('url')}\n  {desc}"
                    )
            except Exception as exc:
                LOG.warning("linear context fetch failed for %s: %s", key, exc)
        if lin_lines:
            sections.append("### Referenced Linear issues\n" + "\n".join(lin_lines))

    if pr_nums and bridge._repo():
        pr_lines = []
        for num in pr_nums:
            pr = bridge.github.view_pr(num)
            if pr:
                author = (pr.get("author") or {}).get("login") or ""
                body_snip = str(pr.get("body") or "").strip()[:500]
                pr_lines.append(
                    f"- PR #{pr.get('number')} ({pr.get('state')}, by @{author}): "
                    f"{pr.get('title')} — {pr.get('url')}\n  {body_snip}"
                )
        if pr_lines:
            sections.append("### Referenced GitHub PRs\n" + "\n".join(pr_lines))

    return ch_name, "\n\n".join(sections)


def handle_slack_mention(
    bridge: Any, data: dict[str, Any], delivery_id: str = ""
) -> dict[str, Any]:
    cfg = bridge.config.get("slack") or {}
    if not cfg.get("enabled"):
        return {"status": "ignored", "reason": "slack disabled"}

    channel = str(data.get("channel") or data.get("channel_id") or "")
    user = str(data.get("user") or data.get("user_id") or "")
    team = str(data.get("team") or data.get("team_id") or data.get("user_team") or "")
    ts = str(data.get("ts") or data.get("event_ts") or "")
    thread_ts = str(data.get("thread_ts") or ts)
    text = str(data.get("text") or "").strip()
    if not channel or channel.startswith("D") or channel in set(cfg.get("ignore_channels") or []):
        return {"status": "filtered", "reason": "channel ignored"}
    allowlist = cfg.get("channel_allowlist") or []
    if allowlist and channel not in allowlist:
        return {"status": "filtered", "reason": "channel not in allowlist"}
    if cfg.get("team_id") and team and team != cfg["team_id"]:
        return {"status": "filtered", "reason": "external Slack team rejected"}
    if data.get("bot_id") or data.get("subtype"):
        return {"status": "filtered", "reason": "bot or subtype message"}
    if cfg.get("ignore_own_messages") and cfg.get("user_id") and user == cfg["user_id"]:
        return {"status": "filtered", "reason": "own message ignored"}
    if not ts or not text or text.startswith(REPLY_PREFIX):
        return {"status": "filtered", "reason": "empty or bridge message"}
    if not message_mentions_owner(text, str(cfg.get("user_id") or ""), cfg.get("mention_names") or []):
        return {"status": "filtered", "reason": "does not mention owner"}

    event_key = f"slack_mention:{channel}:{ts}"
    if bridge.store.has_event(event_key):
        return {"status": "duplicate", "event_key": event_key}
    if bridge.is_paused():
        bridge.store.record_event(event_key, "slack_mention", "ignored_paused")
        return {"status": "ignored_paused", "event_key": event_key}

    ch_name, enriched = enrich_slack_context(bridge, channel, ts, thread_ts, text)
    permalink = slack_permalink(str(cfg.get("workspace_url") or ""), channel, ts)
    item_key = f"slack_mention:{channel}:{thread_ts}:{ts}"
    headline = f"Slack {ch_name}: {text.splitlines()[0].strip()[:90]}"
    prompt = render_template(
        bridge._load_prompt_template("slack-mention.md"),
        {
            "headline": headline,
            "repo": bridge._repo() or bridge._repo_name(),
            "repo_name": bridge._repo_name(),
            "base_branch": bridge._base_branch(),
            "owner_label": bridge._owner_label(),
            "channel_name": ch_name,
            "channel_id": channel,
            "thread_ts": thread_ts,
            "permalink": permalink,
            "author_user_id": user,
            "mention_text": text,
            "collected_context": f"## Collected Context\n{enriched}" if enriched else "",
        },
    )
    role = bridge._swarm_role("slack_mention")
    start_id = bridge.swarm.begin_chat(cwd=bridge._project_cwd(), role=role, prompt=prompt)
    bridge.store.save_thread(
        item_key=item_key,
        source="slack_mention",
        swarm_start_id=start_id,
        swarm_role=role,
        chat_title=headline,
        status="starting",
        slack_channel=channel,
        slack_thread_ts=thread_ts,
        source_url=permalink,
    )
    bridge.store.record_event(event_key, "slack_mention", "chat_starting", item_key=item_key)
    LOG.info("starting swarm chat %s for %s", start_id, item_key)
    return {"status": "chat_starting", "start": start_id}


def handle_linear_issue(
    bridge: Any, data: dict[str, Any], delivery_id: str = ""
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

    label_ids: set[str] = {str(lid) for lid in (issue.get("labelIds") or [])}
    labels_raw = issue.get("labels")
    if isinstance(labels_raw, dict):
        labels_raw = labels_raw.get("nodes") or []
    if isinstance(labels_raw, list):
        for lbl in labels_raw:
            if isinstance(lbl, dict) and lbl.get("id"):
                label_ids.add(str(lbl["id"]))
    if cfg.get("label_id") not in label_ids:
        return {"status": "filtered", "reason": "trigger label absent"}

    item_key = f"linear:{issue_id}"
    event_key = f"linear:{issue_id}:{delivery_id or 'poll'}"
    if bridge.store.get_thread(item_key) is not None:
        bridge.store.record_event(event_key, "linear", "duplicate_issue", item_key=item_key)
        return {"status": "duplicate", "item_key": item_key}
    if bridge.is_paused():
        bridge.store.record_event(event_key, "linear", "ignored_paused")
        return {"status": "ignored_paused", "event_key": event_key}

    lin_key = str(issue.get("identifier") or issue_id[:8])
    lin_title = str(issue.get("title") or "Untitled Linear issue").strip()
    lin_desc = str(issue.get("description") or "(no description)").strip()
    lin_url = str(data.get("url") or issue.get("url") or "")
    headline = f"[{lin_key}] {lin_title[:90]}"
    prompt = render_template(
        bridge._load_prompt_template("linear-task.md"),
        {
            "headline": headline,
            "repo": bridge._repo() or bridge._repo_name(),
            "repo_name": bridge._repo_name(),
            "base_branch": bridge._base_branch(),
            "owner_label": bridge._owner_label(),
            "linear_key": lin_key,
            "linear_title": lin_title,
            "linear_url": lin_url or "n/a",
            "linear_description": lin_desc,
        },
    )
    role = bridge._swarm_role("linear")
    start_id = bridge.swarm.begin_chat(cwd=bridge._project_cwd(), role=role, prompt=prompt)
    bridge.store.save_thread(
        item_key=item_key,
        source="linear",
        swarm_start_id=start_id,
        swarm_role=role,
        chat_title=headline,
        status="starting",
        linear_issue_id=issue_id,
        linear_identifier=lin_key,
        source_url=lin_url or None,
    )
    bridge.store.record_event(event_key, "linear", "chat_starting", item_key=item_key)
    LOG.info("starting swarm chat %s for %s", start_id, lin_key)
    return {"status": "chat_starting", "start": start_id}


def run_linear_poll_once(bridge: Any) -> int:
    linear_cfg = bridge.config.get("linear") or {}
    if not linear_cfg.get("enabled") or not linear_cfg.get("team_id") or not linear_cfg.get("label_id"):
        return 0
    count = 0
    after = bridge.store.get_meta("linear_last_poll_iso") or time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    now_iso = time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime())
    try:
        issues = bridge.composio.fetch_linear_labeled_issues(linear_cfg["team_id"], linear_cfg["label_id"], after)
        for issue in issues:
            res = bridge.process_trigger("LINEAR_ISSUE_UPDATED_TRIGGER", issue, delivery_id="poll")
            if res.get("status") in {"chat_starting", "chat_started"}:
                count += 1
        bridge.store.set_meta("linear_last_poll_iso", now_iso)
    except Exception as exc:
        LOG.warning("linear poll failed: %s", exc)
    return count


def run_github_poll_once(bridge: Any) -> int:
    gh_cfg = bridge.config.get("github") or {}
    if not gh_cfg.get("enabled") or not bridge._repo():
        return 0
    try:
        prs = bridge.github.list_my_prs(
            review_requested=bool(gh_cfg.get("trigger_on_review_requested", True)),
            assigned=bool(gh_cfg.get("trigger_on_assigned", True)),
        )
    except Exception as exc:
        LOG.warning("github poll failed: %s", exc)
        return 0

    with bridge._ingest_lock:
        if bridge.store.get_meta("github_seeded") != "1":
            for pr in prs:
                num = int(pr["number"])
                bridge.store.save_thread(
                    item_key=f"github_pr:{num}",
                    source="github_pr",
                    swarm_session_id="seeded",
                    status="seeded",
                    source_url=str(pr.get("url") or ""),
                    github_pr_number=num,
                    github_head_oid=str(pr.get("headRefOid") or ""),
                )
            bridge.store.set_meta("github_seeded", "1")
            LOG.info("github poller seeded %d existing open PRs", len(prs))
            return 0
        if bridge.is_paused():
            return 0

        created_count = 0
        template = bridge._load_prompt_template("pr-review.md")
        role = bridge._swarm_role("github_pr")
        for pr in prs:
            num = int(pr["number"])
            head_oid = str(pr.get("headRefOid") or "")
            item_key = f"github_pr:{num}"
            existing = bridge.store.get_thread(item_key)
            if existing and existing.get("github_head_oid") == head_oid:
                continue
            pr_title = str(pr.get("title") or f"PR #{num}").strip()
            headline = f"Review PR #{num}: {pr_title[:90]}"
            prompt = render_template(
                template,
                {
                    "headline": headline,
                    "repo": bridge._repo(),
                    "owner_label": bridge._owner_label(),
                    "pr_number": str(num),
                    "pr_title": pr_title,
                    "pr_url": str(pr.get("url") or ""),
                    "reasons": ", ".join(pr.get("_reasons") or ["review_requested"]),
                    "pr_author": (pr.get("author") or {}).get("login") or "unknown",
                    "base_ref": str(pr.get("baseRefName") or bridge._base_branch()),
                    "head_ref": str(pr.get("headRefName") or ""),
                    "head_oid_short": head_oid[:8],
                    "pr_body": str(pr.get("body") or "(empty PR body)").strip()[:3000],
                },
            )
            try:
                start_id = bridge.swarm.begin_chat(cwd=bridge._project_cwd(), role=role, prompt=prompt)
            except Exception as exc:
                LOG.warning("failed starting swarm chat for PR #%d: %s", num, exc)
                continue
            bridge.store.save_thread(
                item_key=item_key,
                source="github_pr",
                swarm_start_id=start_id,
                swarm_role=role,
                chat_title=headline,
                status="starting",
                source_url=str(pr.get("url") or ""),
                github_pr_number=num,
                github_head_oid=head_oid,
            )
            bridge.store.record_event(
                f"github_pr:{num}:{head_oid[:12]}",
                "github_pr",
                "review_chat_starting",
                item_key=item_key,
            )
            created_count += 1
        return created_count
