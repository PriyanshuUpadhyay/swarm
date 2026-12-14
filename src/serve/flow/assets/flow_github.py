"""GitHub PR intake poller relaying unseen PR commits to the persistent Flow Lead."""

from __future__ import annotations

import logging
from typing import TYPE_CHECKING, Any

from flow_clients import SOURCE_GITHUB_PR, truncate_text, wrap_untrusted
from flow_lead import enqueue_trigger

if TYPE_CHECKING:
    from bridge import Bridge

LOG = logging.getLogger("flow-composio-bridge")


def pr_url(repo: str, number: int) -> str:
    return f"https://github.com/{repo}/pull/{number}"


def pr_header(number: int, url: str) -> str:
    # This prefix is the persisted intake identity. It precedes all contributor text.
    return f"- PR: #{number}\n- URL: {url}"


def _pr_event_key(pr: dict[str, Any]) -> tuple[int, str, str]:
    num = int(pr["number"])
    head_oid = str(pr.get("headRefOid") or "")
    return num, head_oid, f"{SOURCE_GITHUB_PR}:{num}:{head_oid[:12]}"


def _seed_existing_prs(bridge: Bridge, prs: list[dict[str, Any]]) -> None:
    for pr in prs:
        _, _, event_key = _pr_event_key(pr)
        bridge.store.record_event(event_key, SOURCE_GITHUB_PR, "seeded")
    bridge.store.set_meta("github_seeded", "1")
    LOG.info("github poller seeded %d existing open PRs", len(prs))


def _relay_pr_event(bridge: Bridge, pr: dict[str, Any]) -> int:
    num, head_oid, event_key = _pr_event_key(pr)
    if bridge.store.has_event(event_key):
        return 0

    url = str(pr.get("url") or "")
    if url.lower() != pr_url(bridge.repo(), num).lower():
        LOG.warning("Ignoring PR #%d: its URL does not match github.repo", num)
        return 0

    item_key = f"{SOURCE_GITHUB_PR}:{num}"
    pr_title = str(pr.get("title") or f"PR #{num}").strip()
    pr_body = str(pr.get("body") or "(empty PR body)").strip()
    reasons = ", ".join(pr.get("_reasons") or ["review_requested"])
    author = (pr.get("author") or {}).get("login") or "unknown"

    header_lines = [
        pr_header(num, url),
        f"- Trigger reason: {reasons}",
        f"- Author: @{author}",
        f"- Base: `{pr.get('baseRefName') or bridge.base_branch()}` | Head: `{pr.get('headRefName') or ''}` (`{head_oid[:8]}`)",
        f"- Full head OID: `{head_oid}`",
        f"- Updated: `{pr.get('updatedAt') or ''}`",
        f"- Default worker role: `{bridge.swarm_role(SOURCE_GITHUB_PR)}`",
    ]

    untrusted = wrap_untrusted(
        "#### PR Title",
        pr_title,
        "",
        "#### PR Description",
        truncate_text(pr_body, 3000),
    )
    payload = "\n".join([*header_lines, "", untrusted])

    res = enqueue_trigger(
        bridge,
        event_key=event_key,
        source=SOURCE_GITHUB_PR,
        item_key=item_key,
        title=f"Review PR #{num}: {pr_title[:90]}",
        payload=payload,
    )
    return 1 if res.get("status") in {"sent_to_lead", "queued_for_lead"} else 0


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
    except Exception:
        LOG.exception("github poll failed")
        return 0

    with bridge.ingest_lock:
        if bridge.store.get_meta("github_seeded") != "1":
            _seed_existing_prs(bridge, prs)
            return 0
        if bridge.is_paused():
            return 0

        return sum(_relay_pr_event(bridge, pr) for pr in prs)
