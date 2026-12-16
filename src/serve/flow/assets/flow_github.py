"""Deterministic GitHub PR intake poller for the Swarm Flow bridge."""

from __future__ import annotations

import json
import logging
import sqlite3
import subprocess
import time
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
                "--json", "number,title,state,url,author,baseRefName,headRefName,headRefOid,body,isDraft",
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


def _build_pr_payload(
    bridge: Bridge, pr: dict[str, Any], reasons: str
) -> tuple[str, DispatchPayload]:
    num = int(pr["number"])
    head_oid = str(pr.get("headRefOid") or "")
    pr_title = str(pr.get("title") or f"PR #{num}").strip()
    pr_body = truncate_text(str(pr.get("body") or "(empty PR body)").strip(), 3000)
    pr_url = str(pr.get("url") or "")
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
    return f"Review PR #{num}: {pr_title[:90]}", payload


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

    reasons = ", ".join(pr.get("_reasons") or ["review_requested"])
    title, payload = _build_pr_payload(bridge, pr, reasons)

    debounce_secs = max(0, int(gh_cfg.get("debounce_secs", DEFAULT_PR_DEBOUNCE_SECS)))
    debounce_max_secs = max(
        debounce_secs, int(gh_cfg.get("debounce_max_secs", DEFAULT_PR_DEBOUNCE_MAX_SECS))
    )

    res = enqueue_dispatch(
        bridge,
        event_key=event_key,
        source=SOURCE_GITHUB_PR,
        item_key=item_key,
        title=title,
        payload=payload,
        debounce_secs=debounce_secs,
        debounce_max_secs=debounce_max_secs,
        pump_immediately=False,
        now_unix_secs=now_unix_secs,
    )
    return 1 if res.get("status") in {"debouncing", "queued", "dispatched"} else 0


def _validate_pr_resend_db(
    conn: sqlite3.Connection, item_key: str, event_key: str | None
) -> tuple[int, str | None]:
    queued = conn.execute(
        "SELECT status FROM dispatch_queue WHERE item_key = ? "
        "ORDER BY (status = 'uncertain') DESC LIMIT 1",
        (item_key,),
    ).fetchone()
    if queued is not None:
        if queued["status"] == "uncertain":
            return 409, "This PR has an unconfirmed event in the dispatch queue."
        return 200, "already_queued"

    if event_key is not None:
        ev = conn.execute(
            "SELECT source, disposition FROM events WHERE event_key = ?", (event_key,)
        ).fetchone()
        if ev is None:
            return 404, "Flow event not found."
        if ev["source"] != SOURCE_GITHUB_PR:
            return 409, "PR fallback resend only applies to GitHub PR events."
        if ev["disposition"] not in ("dispatch_failed", "dismissed"):
            return 409, f"Cannot resend event in status '{ev['disposition']}'."
        return 200, None

    thread = conn.execute(
        "SELECT source, status FROM threads WHERE item_key = ?", (item_key,)
    ).fetchone()
    if thread is None:
        return 404, "Flow chat not found."
    if thread["source"] != SOURCE_GITHUB_PR:
        return 409, "PR fallback resend only applies to GitHub PR chats."
    if thread["status"] not in ("start_failed", "ended_empty", "missing"):
        return 409, f"Cannot resend chat in status '{thread['status']}'."
    return 200, None


def _requeue_github_pr(
    bridge: Bridge,
    *,
    item_key: str,
    head_event_key: str,
    title: str,
    payload_json: str,
    exit_event_key: str | None,
    now_unix_secs: float | None,
) -> tuple[int, str]:
    now = int(time.time()) if now_unix_secs is None else int(now_unix_secs)
    with bridge.store.write_tx() as conn:
        code, msg = _validate_pr_resend_db(conn, item_key, exit_event_key)
        if code != 200:
            return code, msg or "Cannot resend PR."
        if msg == "already_queued":
            return 200, "already_queued"

        if exit_event_key is None:
            conn.execute(
                "UPDATE threads SET github_head_oid = NULL, swarm_session_id = '' "
                "WHERE item_key = ? AND status IN ('start_failed', 'ended_empty', 'missing')",
                (item_key,),
            )
        elif exit_event_key != head_event_key:
            conn.execute(
                "UPDATE events SET disposition = 'rule_superseded' "
                "WHERE event_key = ? AND source = ? AND disposition IN ('dispatch_failed', 'dismissed')",
                (exit_event_key, SOURCE_GITHUB_PR),
            )

        conn.execute(
            "INSERT INTO events(event_key, item_key, source, received_unix_secs, disposition) "
            "VALUES(?, NULL, ?, ?, 'queued') "
            "ON CONFLICT(event_key) DO UPDATE SET received_unix_secs = excluded.received_unix_secs, "
            "disposition = 'queued'",
            (head_event_key, SOURCE_GITHUB_PR, now),
        )
        conn.execute(
            "INSERT INTO dispatch_queue("
            "item_key, event_key, source, title, status, payload_json, "
            "first_seen_unix_secs, updated_unix_secs, ready_after_unix_secs"
            ") VALUES(?, ?, ?, ?, 'queued', ?, ?, ?, ?)",
            (item_key, head_event_key, SOURCE_GITHUB_PR, title, payload_json, now, now, now),
        )
        conn.execute(
            "INSERT OR REPLACE INTO dispatch_archive("
            "event_key, item_key, source, title, payload_json, archived_unix_secs"
            ") VALUES(?, ?, ?, ?, ?, ?)",
            (head_event_key, item_key, SOURCE_GITHUB_PR, title, payload_json, now),
        )
        return 200, "queued"


def resend_github_pr(
    bridge: Bridge,
    *,
    pr_number: int,
    item_key: str,
    event_key: str | None = None,
    now_unix_secs: float | None = None,
) -> tuple[int, dict[str, Any]]:
    """Re-fetch a pre-archive failed GitHub PR and queue it immediately for dispatch."""
    bridge.reload_config_if_changed()
    if type(pr_number) is not int or pr_number <= 0:
        return 400, {"error": "Invalid pr_number."}
    if not bridge.repo():
        return 409, {"error": "GitHub repository is not configured."}
    if bridge.scoped_key(f"{SOURCE_GITHUB_PR}:{pr_number}") != item_key:
        return 409, {"error": "PR item_key does not match the active Flow workspace."}

    with bridge.store.write_tx() as conn:
        code, msg = _validate_pr_resend_db(conn, item_key, event_key)
    if code != 200:
        return code, {"error": msg or "Cannot resend PR."}
    if msg == "already_queued":
        return 200, {"ok": True, "status": "already_queued", "paused": bridge.is_paused(reload=False)}

    pr, err = bridge.github.view_pr(pr_number)
    if pr is None:
        return 502, {"error": f"Could not fetch PR #{pr_number} from GitHub: {err or 'unknown error'}"}

    state = str(pr.get("state") or "").upper()
    if state != "OPEN":
        return 409, {"error": f"PR #{pr_number} is {state.lower() or 'closed'}, not open."}

    head_oid = str(pr.get("headRefOid") or "").strip()
    if not head_oid:
        return 502, {"error": f"PR #{pr_number} did not return a head commit SHA."}

    with bridge.ingest_lock:
        bridge.reload_config_if_changed()
        if bridge.scoped_key(f"{SOURCE_GITHUB_PR}:{pr_number}") != item_key:
            return 409, {"error": "Flow workspace changed while fetching the PR."}

        url = str(pr.get("url") or "")
        if url.lower() != _pr_url(bridge.repo(), pr_number).lower():
            return 409, {"error": f"PR #{pr_number} does not match the configured repository."}

        gh_cfg = bridge.config.get("github") or {}
        if gh_cfg.get("ignore_drafts", True) and bool(pr.get("isDraft")):
            return 409, {"error": f"PR #{pr_number} is currently a draft."}

        _, _, head_event_key = _pr_event_key(bridge, pr)
        title, payload = _build_pr_payload(bridge, pr, "manual resend")
        payload_json = json.dumps(
            dict(
                payload,
                project_cwd=bridge.project_cwd(),
                repository=bridge.repo(),
                delivery_scope=bridge.delivery_scope(),
            ),
            ensure_ascii=False,
        )
        code, result = _requeue_github_pr(
            bridge,
            item_key=item_key,
            head_event_key=head_event_key,
            title=title,
            payload_json=payload_json,
            exit_event_key=event_key,
            now_unix_secs=now_unix_secs,
        )
        if code != 200:
            return code, {"error": result}

    paused = bridge.is_paused(reload=False)
    if not paused:
        bridge.trigger_pump_async()
    return 200, {"ok": True, "status": result, "event_key": head_event_key, "paused": paused}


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
