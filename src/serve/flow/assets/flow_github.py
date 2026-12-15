"""Deterministic GitHub PR intake poller for the Swarm Flow bridge."""

from __future__ import annotations

import json
import logging
import subprocess
from typing import TYPE_CHECKING, Any

from flow_clients import SOURCE_GITHUB_PR, SUBPROCESS_TIMEOUT_SECS, sanitize_untrusted, truncate_text, wrap_untrusted
from flow_rules import (
    DEFAULT_PR_DEBOUNCE_MAX_SECS,
    DEFAULT_PR_DEBOUNCE_SECS,
    DispatchPayload,
    enqueue_dispatch,
    evaluate_github_pr_rules,
    pump_dispatch_queue_once,
)

if TYPE_CHECKING:
    from bridge import Bridge

LOG = logging.getLogger("flow-composio-bridge")


class GitHubClient:
    def __init__(self, gh_bin: str, repo: str, base_branch: str) -> None:
        self.gh_bin = gh_bin
        self.repo = repo
        self.base_branch = base_branch

    def _run_gh(self, args: list[str]) -> str:
        proc = subprocess.run(
            [self.gh_bin, *args],
            capture_output=True,
            text=True,
            timeout=SUBPROCESS_TIMEOUT_SECS,
        )
        if proc.returncode != 0:
            raise RuntimeError(
                f"gh {' '.join(args[:3])} failed ({proc.returncode}): {proc.stderr.strip()[:240]}"
            )
        return proc.stdout

    def list_my_prs(self, review_requested: bool, assigned: bool) -> list[dict[str, Any]]:
        if not self.repo:
            return []

        fields = "number,title,url,author,baseRefName,headRefName,headRefOid,updatedAt,body,isDraft"
        by_num: dict[int, dict[str, Any]] = {}
        queries: list[tuple[str, str]] = []
        if review_requested:
            queries.append(("review_requested", "review-requested:@me is:open"))
        if assigned:
            queries.append(("assigned", "assignee:@me is:open"))

        for reason, search in queries:
            out = self._run_gh([
                "pr", "list", "--repo", self.repo, "--search", search,
                "--limit", "20", "--json", fields,
            ])
            for pr in json.loads(out or "[]"):
                num = int(pr["number"])
                if num in by_num:
                    by_num[num].setdefault("_reasons", []).append(reason)
                else:
                    pr["_reasons"] = [reason]
                    by_num[num] = pr

        return list(by_num.values())

    def view_pr(self, number: int) -> tuple[dict[str, Any] | None, str | None]:
        if not self.repo:
            return None, "github.repo not configured"

        try:
            out = self._run_gh([
                "pr", "view", str(number), "--repo", self.repo,
                "--json", "number,title,state,url,author,baseRefName,headRefName,body",
            ])
            return json.loads(out), None
        except (RuntimeError, subprocess.TimeoutExpired, ValueError, OSError) as exc:
            LOG.warning("gh pr view #%d failed: %s", number, exc)
            return None, str(exc)


def _pr_url(repo: str, number: int) -> str:
    return f"https://github.com/{repo}/pull/{number}"


def _pr_event_key(bridge: Bridge, pr: dict[str, Any]) -> tuple[str, str, str]:
    num = int(pr["number"])
    head_oid = str(pr.get("headRefOid") or "")
    item_key = bridge.scoped_key(f"{SOURCE_GITHUB_PR}:{num}")
    return item_key, head_oid, f"{item_key}:{head_oid[:12]}"


def _seed_existing_prs(bridge: Bridge, gh_cfg: dict[str, Any], prs: list[dict[str, Any]]) -> None:
    for pr in prs:
        action, _ = evaluate_github_pr_rules(gh_cfg, bridge.base_branch(), pr)
        if action == "ignore_transient":
            continue
        _, _, event_key = _pr_event_key(bridge, pr)
        bridge.store.record_event(event_key, SOURCE_GITHUB_PR, "seeded")
    bridge.store.set_meta(bridge.scoped_key("github_seeded"), "1")
    LOG.info("github poller seeded %d existing open PRs", len(prs))


def _enqueue_pr_event(
    bridge: Bridge,
    gh_cfg: dict[str, Any],
    pr: dict[str, Any],
    *,
    now_unix_secs: float | None = None,
) -> int:
    num = int(pr["number"])
    item_key, head_oid, event_key = _pr_event_key(bridge, pr)
    rule_action, rule_reason = evaluate_github_pr_rules(gh_cfg, bridge.base_branch(), pr)
    if rule_action is None:
        existing = bridge.store.get_thread(item_key)
        if existing and existing.get("status") != "seeded" and existing.get("github_head_oid") == head_oid:
            rule_action, rule_reason = "rule_skip", "head already tracked"

    if rule_action is not None:
        skip_reason = rule_reason if rule_action == "rule_skip" else None
        bridge.store.cancel_pending_pr(item_key, event_key, skip_reason, now_unix_secs)
        return 0

    url = str(pr.get("url") or "")
    if num <= 0 or url.lower() != _pr_url(bridge.repo(), num).lower():
        LOG.warning("Ignoring PR #%d: its URL does not match github.repo", num)
        return 0

    pr_title = str(pr.get("title") or f"PR #{num}").strip()
    pr_body = truncate_text(str(pr.get("body") or "(empty PR body)").strip(), 3000)
    pr_url = str(pr.get("url") or "")
    reasons = ", ".join(pr.get("_reasons") or ["review_requested"])
    author = (pr.get("author") or {}).get("login") or "unknown"
    base_ref = str(pr.get("baseRefName") or bridge.base_branch())
    head_ref = str(pr.get("headRefName") or "")

    prompt_vars = {
        "repo": bridge.repo() or bridge.repo_name(),
        "owner_label": bridge.owner_label(),
        "pr_number": str(num),
        "pr_title": sanitize_untrusted(pr_title),
        "pr_url": pr_url,
        "reasons": reasons,
        "pr_author": author,
        "base_ref": base_ref,
        "head_ref": head_ref,
        "head_oid_short": head_oid[:8],
        "pr_body": sanitize_untrusted(pr_body),
    }

    followup_text = "\n".join([
        f"New commit pushed on PR #{num} ({pr_url}).",
        f"- Head: `{head_ref}` (`{head_oid[:8]}` / `{head_oid}`)",
        f"- Trigger reason: {reasons}",
        "",
        "Please update your review for the new commits since your last pass, keep the same output sections (`ACTION: PR_REVIEW`, `## Verdict`, `## Summary`, `## Draft Review Comments`), and stop before posting to GitHub.",
        "",
        wrap_untrusted("#### PR Title", pr_title, "", "#### PR Description", pr_body),
    ])

    payload: DispatchPayload = {
        "role": bridge.swarm_role(SOURCE_GITHUB_PR),
        "prompt_template": "pr-review.md",
        "prompt_vars": prompt_vars,
        "followup_text": followup_text,
        "source_url": pr_url,
        "pr_number": num,
        "head_oid": head_oid,
        "related_prs": [],
        "related_linear_keys": [],
    }

    debounce_secs = max(0, int(gh_cfg.get("debounce_secs", DEFAULT_PR_DEBOUNCE_SECS)))
    debounce_max_secs = max(
        debounce_secs, int(gh_cfg.get("debounce_max_secs", DEFAULT_PR_DEBOUNCE_MAX_SECS))
    )

    res = enqueue_dispatch(
        bridge,
        event_key=event_key,
        source=SOURCE_GITHUB_PR,
        item_key=item_key,
        title=f"Review PR #{num}: {pr_title[:90]}",
        payload=payload,
        debounce_secs=debounce_secs,
        debounce_max_secs=debounce_max_secs,
        pump_immediately=False,
        now_unix_secs=now_unix_secs,
    )
    return 1 if res.get("status") in {"debouncing", "queued", "dispatched"} else 0


def run_github_poll_once(bridge: Bridge, now_unix_secs: float | None = None) -> int:
    bridge.reload_config_if_changed()
    poll_config = bridge.config
    workspace = (bridge.project_cwd(), bridge.repo())
    gh_cfg = poll_config.get("github") or {}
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
        paused = bridge.is_paused()
        if bridge.config is not poll_config:
            return 0
        if workspace != (bridge.project_cwd(), bridge.repo()):
            return 0
        if paused:
            # The resume action can pump before the next poll. Invalidate stale
            # work now, but leave new heads unseen until intake resumes.
            for pr in prs:
                item_key, _, event_key = _pr_event_key(bridge, pr)
                action, _ = evaluate_github_pr_rules(gh_cfg, bridge.base_branch(), pr)
                bridge.store.reconcile_paused_pr(item_key, event_key if action is None else None)
            return 0

        if bridge.store.get_meta(bridge.scoped_key("github_seeded")) != "1":
            _seed_existing_prs(bridge, gh_cfg, prs)
            return 0

        queued = sum(_enqueue_pr_event(bridge, gh_cfg, pr, now_unix_secs=now_unix_secs) for pr in prs)

    # Pump once after all PRs from this poll tick are enqueued to avoid per-PR delivery races.
    pump_dispatch_queue_once(bridge, now_unix_secs=now_unix_secs)
    return queued
