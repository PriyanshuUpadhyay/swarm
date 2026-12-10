"""Slack, Linear, and GitHub intake handlers for the Swarm-native Flow bridge."""

from __future__ import annotations

import logging
from typing import TYPE_CHECKING, Any

from flow_clients import (
    extract_references,
    message_mentions_owner,
    render_template,
    sanitize_untrusted,
    slack_permalink,
    truncate_text,
)
from flow_delivery import (
    REPLY_PREFIX,
    SOURCE_GITHUB_PR,
    SOURCE_LINEAR,
    SOURCE_SLACK_MENTION,
    prompt_section_vars,
)
from flow_store import iso_utc

if TYPE_CHECKING:
    from bridge import Bridge

IGNORED_LINEAR_STATE_TYPES = frozenset({"completed", "canceled", "cancelled"})
ACTIVE_THREAD_STATUSES = frozenset({"starting", "open", "waiting"})
MAX_INTAKE_ATTEMPTS = 3

LOG = logging.getLogger("flow-composio-bridge")


def _collect_slack_messages(
    bridge: Bridge, channel: str, ts: str, thread_ts: str
) -> tuple[str, str]:
    try:
        if thread_ts and thread_ts != ts:
            msgs = bridge.composio.fetch_slack_thread(channel, thread_ts, limit=25)
            label = "Slack thread messages"
        else:
            msgs = list(reversed(bridge.composio.fetch_slack_history(channel, limit=8)))
            label = "Recent channel messages"

        lines: list[str] = []
        raw_texts: list[str] = []
        for m in msgs:
            m_user = m.get("user") or m.get("bot_id") or "unknown"
            m_ts = m.get("ts") or ""
            m_text = str(m.get("text") or "").strip()
            if m_text:
                lines.append(f"- [{m_ts}] {m_user}: {truncate_text(m_text, 500)}")
                raw_texts.append(m_text)

        if not lines:
            return "", ""

        clipped = lines[-20:]
        prefix = "...[older messages omitted]\n" if len(lines) > 20 else ""
        return f"### {label}\n{prefix}" + "\n".join(clipped), "\n".join(raw_texts)
    except Exception as exc:
        LOG.warning("slack context fetch failed: %s", exc)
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
            LOG.warning("linear context fetch failed for %s: %s", key, exc)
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


def enrich_slack_context(
    bridge: Bridge, channel: str, ts: str, thread_ts: str, text: str
) -> tuple[str, str]:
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

    return ch_name, "\n\n".join(sections)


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


def handle_slack_mention(bridge: Bridge, data: dict[str, Any]) -> dict[str, Any]:
    cfg = bridge.config.get("slack") or {}
    if not cfg.get("enabled"):
        return {"status": "ignored", "reason": "slack disabled"}

    reason, fields = _filter_slack_mention(cfg, data)
    if reason:
        return {"status": "filtered", "reason": reason}

    channel, user, ts = fields["channel"], fields["user"], fields["ts"]
    thread_ts, text = fields["thread_ts"], fields["text"]
    event_key = f"{SOURCE_SLACK_MENTION}:{channel}:{ts}"
    if bridge.store.has_event(event_key):
        return {"status": "duplicate", "event_key": event_key}
    if bridge.is_paused():
        bridge.store.record_event(event_key, SOURCE_SLACK_MENTION, "ignored_paused")
        return {"status": "ignored_paused", "event_key": event_key}

    ch_name, enriched = enrich_slack_context(bridge, channel, ts, thread_ts, text)
    permalink = slack_permalink(str(cfg.get("workspace_url") or ""), channel, ts)
    item_key = f"{SOURCE_SLACK_MENTION}:{channel}:{thread_ts}:{ts}"
    headline = f"Slack {ch_name}: {text.splitlines()[0].strip()[:90]}"

    prompt_vars = {
        **prompt_section_vars(),
        "repo": bridge.repo() or bridge.repo_name(),
        "repo_name": bridge.repo_name(),
        "base_branch": bridge.base_branch(),
        "owner_label": bridge.owner_label(),
        "channel_name": ch_name,
        "channel_id": channel,
        "thread_ts": thread_ts,
        "permalink": permalink,
        "author_user_id": user,
        "mention_text": sanitize_untrusted(text),
        "collected_context": (
            f"## Collected Context\n{sanitize_untrusted(enriched)}" if enriched else ""
        ),
    }

    prompt = render_template(bridge.load_prompt_template("slack-mention.md"), prompt_vars)

    role = bridge.swarm_role(SOURCE_SLACK_MENTION)
    try:
        start_id = bridge.swarm.begin_chat(cwd=bridge.project_cwd(), role=role, prompt=prompt)
    except Exception as exc:
        LOG.warning("failed starting swarm chat for %s: %s", item_key, exc)
        bridge.store.record_event(event_key, SOURCE_SLACK_MENTION, "start_error")
        return {"status": "error", "reason": str(exc)}

    bridge.store.save_thread(
        item_key=item_key,
        source=SOURCE_SLACK_MENTION,
        swarm_start_id=start_id,
        swarm_role=role,
        chat_title=headline,
        status="starting",
        slack_channel=channel,
        slack_thread_ts=thread_ts,
        source_url=permalink,
    )
    bridge.store.record_event(event_key, SOURCE_SLACK_MENTION, "chat_starting", item_key=item_key)
    LOG.info("starting swarm chat %s for %s", start_id, item_key)
    return {"status": "chat_starting", "start": start_id}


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
    bridge: Bridge, data: dict[str, Any], delivery_id: str = ""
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

    item_key = f"{SOURCE_LINEAR}:{issue_id}"
    event_key = f"{SOURCE_LINEAR}:{issue_id}:{delivery_id or 'poll'}"
    if bridge.store.get_thread(item_key) is not None:
        bridge.store.record_event(event_key, SOURCE_LINEAR, "duplicate_issue", item_key=item_key)
        return {"status": "duplicate", "item_key": item_key}
    if bridge.is_paused():
        bridge.store.record_event(event_key, SOURCE_LINEAR, "ignored_paused")
        return {"status": "ignored_paused", "event_key": event_key}

    lin_key = str(issue.get("identifier") or issue_id[:8])
    lin_title = str(issue.get("title") or "Untitled Linear issue").strip()
    lin_desc = str(issue.get("description") or "(no description)").strip()
    lin_url = str(data.get("url") or issue.get("url") or "")
    headline = f"[{lin_key}] {lin_title[:90]}"

    prompt_vars = {
        **prompt_section_vars(),
        "repo": bridge.repo() or bridge.repo_name(),
        "repo_name": bridge.repo_name(),
        "base_branch": bridge.base_branch(),
        "owner_label": bridge.owner_label(),
        "linear_key": lin_key,
        "linear_title": sanitize_untrusted(lin_title),
        "linear_url": lin_url or "n/a",
        "linear_description": sanitize_untrusted(lin_desc),
    }
    prompt = render_template(bridge.load_prompt_template("linear-task.md"), prompt_vars)

    role = bridge.swarm_role(SOURCE_LINEAR)
    start_id = bridge.swarm.begin_chat(cwd=bridge.project_cwd(), role=role, prompt=prompt)

    bridge.store.save_thread(
        item_key=item_key,
        source=SOURCE_LINEAR,
        swarm_start_id=start_id,
        swarm_role=role,
        chat_title=headline,
        status="starting",
        linear_issue_id=issue_id,
        linear_identifier=lin_key,
        source_url=lin_url or None,
    )
    bridge.store.record_event(event_key, SOURCE_LINEAR, "chat_starting", item_key=item_key)
    LOG.info("starting swarm chat %s for %s", start_id, lin_key)
    return {"status": "chat_starting", "start": start_id}


def run_linear_poll_once(bridge: Bridge) -> int:
    bridge.reload_config_if_changed()
    linear_cfg = bridge.config.get("linear") or {}
    if not linear_cfg.get("enabled") or not linear_cfg.get("team_id") or not linear_cfg.get("label_id"):
        return 0
    if bridge.is_paused():
        return 0

    after = bridge.store.get_meta("linear_last_poll_iso") or iso_utc()
    now_iso = iso_utc()

    try:
        issues = bridge.composio.fetch_linear_labeled_issues(
            linear_cfg["team_id"], linear_cfg["label_id"], after
        )
    except Exception as exc:
        LOG.warning("linear poll failed: %s", exc)
        return 0

    count = 0
    all_settled = True

    for issue in issues:
        issue_id = str(issue.get("id") or "")
        fail_key = f"linear:{issue_id}"
        try:
            res = bridge.process_trigger("LINEAR_ISSUE_UPDATED_TRIGGER", issue, delivery_id="poll")
            bridge.clear_failure(fail_key)
            if res.get("status") in {"chat_starting", "chat_started"}:
                count += 1
        except Exception as exc:
            fails = bridge.record_failure(fail_key)
            LOG.warning("linear intake failed (%d/%d) for %s: %s", fails, MAX_INTAKE_ATTEMPTS, issue_id, exc)
            if fails < MAX_INTAKE_ATTEMPTS:
                all_settled = False
            else:
                bridge.store.record_event(f"{SOURCE_LINEAR}:{issue_id}:failed", SOURCE_LINEAR, "intake_failed")

    if all_settled:
        bridge.store.set_meta("linear_last_poll_iso", now_iso)
    return count


def _seed_existing_prs(bridge: Bridge, prs: list[dict[str, Any]]) -> None:
    for pr in prs:
        num = int(pr["number"])
        bridge.store.save_thread(
            item_key=f"{SOURCE_GITHUB_PR}:{num}",
            source=SOURCE_GITHUB_PR,
            swarm_session_id="seeded",
            status="seeded",
            source_url=str(pr.get("url") or ""),
            github_pr_number=num,
            github_head_oid=str(pr.get("headRefOid") or ""),
        )
    bridge.store.set_meta("github_seeded", "1")
    LOG.info("github poller seeded %d existing open PRs", len(prs))


def _start_pr_review(bridge: Bridge, pr: dict[str, Any], template: str, role: str) -> bool:
    num = int(pr["number"])
    head_oid = str(pr.get("headRefOid") or "")
    item_key = f"{SOURCE_GITHUB_PR}:{num}"
    existing = bridge.store.get_thread(item_key)
    if existing and (
        existing.get("github_head_oid") == head_oid
        or existing.get("status") in ACTIVE_THREAD_STATUSES
    ):
        return False

    fail_key = f"gh:{num}:{head_oid[:12]}"
    if bridge.failure_count(fail_key) >= MAX_INTAKE_ATTEMPTS:
        return False

    pr_title = str(pr.get("title") or f"PR #{num}").strip()
    headline = f"Review PR #{num}: {pr_title[:90]}"
    prompt_vars = {
        **prompt_section_vars(),
        "repo": bridge.repo(),
        "owner_label": bridge.owner_label(),
        "pr_number": str(num),
        "pr_title": sanitize_untrusted(pr_title),
        "pr_url": str(pr.get("url") or ""),
        "reasons": ", ".join(pr.get("_reasons") or ["review_requested"]),
        "pr_author": (pr.get("author") or {}).get("login") or "unknown",
        "base_ref": str(pr.get("baseRefName") or bridge.base_branch()),
        "head_ref": str(pr.get("headRefName") or ""),
        "head_oid_short": head_oid[:8],
        "pr_body": sanitize_untrusted(truncate_text(str(pr.get("body") or "(empty PR body)").strip(), 3000)),
    }

    prompt = render_template(template, prompt_vars)

    try:
        start_id = bridge.swarm.begin_chat(cwd=bridge.project_cwd(), role=role, prompt=prompt)
    except Exception as exc:
        fails = bridge.record_failure(fail_key)
        LOG.warning("failed starting swarm chat (%d/%d) for PR #%d: %s", fails, MAX_INTAKE_ATTEMPTS, num, exc)
        if fails >= MAX_INTAKE_ATTEMPTS:
            bridge.store.record_event(f"{SOURCE_GITHUB_PR}:{num}:{head_oid[:12]}", SOURCE_GITHUB_PR, "intake_failed")
        return False

    bridge.clear_failure(fail_key)
    bridge.store.save_thread(
        item_key=item_key,
        source=SOURCE_GITHUB_PR,
        swarm_start_id=start_id,
        swarm_role=role,
        chat_title=headline,
        status="starting",
        source_url=str(pr.get("url") or ""),
        github_pr_number=num,
        github_head_oid=head_oid,
    )

    bridge.store.record_event(
        f"{SOURCE_GITHUB_PR}:{num}:{head_oid[:12]}",
        SOURCE_GITHUB_PR,
        "review_chat_starting",
        item_key=item_key,
    )
    return True


def run_github_poll_once(bridge: Bridge) -> int:
    bridge.reload_config_if_changed()
    gh_cfg = bridge.config.get("github") or {}
    if not gh_cfg.get("enabled") or not bridge.repo():
        return 0

    try:
        prs = bridge.github.list_my_prs(
            review_requested=bool(gh_cfg.get("trigger_on_review_requested", True)),
            assigned=bool(gh_cfg.get("trigger_on_assigned", True)),
        )
    except Exception as exc:
        LOG.warning("github poll failed: %s", exc)
        return 0

    with bridge.ingest_lock:
        if bridge.store.get_meta("github_seeded") != "1":
            _seed_existing_prs(bridge, prs)
            return 0
        if bridge.is_paused():
            return 0

        template = bridge.load_prompt_template("pr-review.md")
        role = bridge.swarm_role(SOURCE_GITHUB_PR)
        return sum(1 for pr in prs if _start_pr_review(bridge, pr, template, role))
