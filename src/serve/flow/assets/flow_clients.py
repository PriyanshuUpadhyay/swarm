"""External clients and parsing helpers for the Swarm-native Flow bridge."""

from __future__ import annotations

import base64
import hashlib
import hmac
import json
import logging
import pathlib
import re
import subprocess
import time
import urllib.error
import urllib.parse
import urllib.request
from typing import TYPE_CHECKING, Any

from flow_slack import slack_message_page

if TYPE_CHECKING:
    from bridge import Bridge

SIGNATURE_TOLERANCE_SECS = 300
HTTP_TIMEOUT_SECS = 20
# Give the CLI budgets in src/serve/cli_process.rs five seconds of HTTP overhead.
SEND_TIMEOUT_SECS = 25
RESUME_TIMEOUT_SECS = 65
SUBPROCESS_TIMEOUT_SECS = 30
MAX_LINEAR_PAGES = 10

REPLY_PREFIX = "[Flow]"
SKIP_MARKER = "ACTION: SKIP"
SOURCE_GITHUB_PR = "github_pr"
SOURCE_SLACK_MENTION = "slack_mention"
SOURCE_SLACK_MONITOR = "slack_monitor"
SOURCE_LINEAR = "linear"

# Wire state words emitted by Swarm's AgentState::as_sql (src/agent_state.rs).
WORKING_AGENT_STATES = frozenset({"working"})
BLOCKED_AGENT_STATES = frozenset({"blocked"})
FINISHED_AGENT_STATES = frozenset({"done", "error"})

UNTRUSTED_TAG = "untrusted_context"

LINEAR_KEY_RE = re.compile(r"\b([A-Z][A-Z0-9]{1,9}-\d+)\b")
GH_PR_HASH_RE = re.compile(r"(?:^|[\s(])#(\d{1,6})\b")
TEMPLATE_VAR_RE = re.compile(r"\{([a-zA-Z0-9_]+)\}")

LOG = logging.getLogger("flow-composio-bridge")


def chair_of(agents: list[dict[str, Any]]) -> tuple[dict[str, Any] | None, bool, str]:
    """Return (orchestrator_agent, alive, lowercased_state) from a session's agent list."""
    chair = next((a for a in agents if a.get("id") == "orchestrator"), None)
    if not chair:
        return None, False, ""
    return chair, bool(chair.get("alive")), str(chair.get("state") or "").lower()


def project_cwd_of(config: dict[str, Any]) -> str:
    cwd = str((config.get("swarm") or {}).get("project_cwd") or "").strip()
    if not cwd:
        raise RuntimeError("swarm.project_cwd is not configured")
    return cwd


def reply_hash(text: str) -> str:
    cleaned = text.strip()
    if not cleaned:
        return ""
    return hashlib.sha256(cleaned.encode("utf-8")).hexdigest()[:16]


def read_keychain(service: str) -> str:
    try:
        out = subprocess.check_output(
            ["/usr/bin/security", "find-generic-password", "-s", service, "-w"],
            text=True,
            stderr=subprocess.DEVNULL,
            timeout=5,
        )
        return out.strip()
    except (subprocess.CalledProcessError, subprocess.TimeoutExpired, OSError):
        return ""


def verify_composio_signature(
    secret: str,
    webhook_id: str,
    webhook_timestamp: str,
    webhook_signature: str,
    raw_body: bytes,
    now_unix_secs: float | None = None,
) -> bool:
    """Verify Composio V3 webhook HMAC-SHA256 signature fail-closed."""
    if not secret or not webhook_id or not webhook_timestamp or not webhook_signature:
        return False

    try:
        ts_val = int(webhook_timestamp)
    except ValueError:
        return False

    now = time.time() if now_unix_secs is None else now_unix_secs
    if abs(now - ts_val) > SIGNATURE_TOLERANCE_SECS:
        return False

    signed_payload = f"{webhook_id}.{webhook_timestamp}.".encode("utf-8") + raw_body
    expected_bytes = base64.b64encode(
        hmac.new(secret.encode("utf-8"), signed_payload, hashlib.sha256).digest()
    )

    candidates = [
        part[3:].encode("utf-8")
        for part in webhook_signature.split()
        if part.startswith("v1,") and len(part) > 3
    ]
    if not candidates:
        return False

    return any(hmac.compare_digest(cand, expected_bytes) for cand in candidates)


def message_mentions_owner(text: str, user_id: str, mention_names: list[str]) -> bool:
    if not text:
        return False
    if user_id and f"<@{user_id}>" in text:
        return True

    for name in mention_names:
        cleaned = name.strip()
        if cleaned and re.search(rf"\b{re.escape(cleaned)}\b", text, re.IGNORECASE):
            return True
    return False


def extract_references(text: str, repo: str = "") -> tuple[list[str], list[int]]:
    linear_keys: list[str] = []
    for key in LINEAR_KEY_RE.findall(text):
        if key not in linear_keys:
            linear_keys.append(key)

    pr_nums: list[int] = []
    url_matches = (
        re.findall(rf"github\.com/{re.escape(repo)}/pull/(\d+)", text) if repo else []
    )
    for raw in url_matches + GH_PR_HASH_RE.findall(text):
        num = int(raw)
        if num not in pr_nums:
            pr_nums.append(num)
    return linear_keys[:3], pr_nums[:3]


def fresh_config(bridge: Bridge) -> dict[str, Any]:
    """Read current permissions without falling back to stale settings on a read error."""
    if bridge.config_path is None:
        return bridge.config
    cfg = json.loads(bridge.config_path.read_text(encoding="utf-8"))
    if not isinstance(cfg, dict) or any(not isinstance(cfg.get(k, {}), dict) for k in ("monitor", "slack")):
        raise ValueError("Invalid Slack or monitor settings")
    return cfg


def draft_dm_channel(slack_cfg: dict[str, Any]) -> str | None:
    draft_dm = str(slack_cfg.get("draft_dm_channel_id") or "").strip()
    return draft_dm if draft_dm.startswith("D") else None


def slack_permalink(workspace_url: str, channel: str, ts: str) -> str:
    compact = ts.replace(".", "")
    base = workspace_url.rstrip("/")
    if not base:
        return f"slack://{channel}/{ts}"
    return f"{base}/archives/{channel}/p{compact}"


def sanitize_untrusted(text: str) -> str:
    """Prevent untrusted text from closing the prompt's untrusted_context block."""
    return re.sub(
        rf"</\s*{UNTRUSTED_TAG}\s*>",
        f"&lt;/{UNTRUSTED_TAG}&gt;",
        text,
        flags=re.IGNORECASE,
    )


def wrap_untrusted(*sections: str) -> str:
    body = "\n".join(sanitize_untrusted(s) for s in sections if s is not None)
    return f"<{UNTRUSTED_TAG}>\n{body}\n</{UNTRUSTED_TAG}>"


def truncate_text(text: str, limit: int) -> str:
    if len(text) <= limit:
        return text
    return text[:limit] + " ...[truncated]"


def render_template(template_text: str, values: dict[str, str]) -> str:
    """Single-pass {key} substitution so inserted values are never re-expanded."""
    return TEMPLATE_VAR_RE.sub(lambda m: values.get(m.group(1), m.group(0)), template_text)


def extract_section(text: str, heading: str, max_chars: int = 1600) -> str | None:
    pattern = rf"(?im)^##\s*{re.escape(heading)}\s*$\n(.*?)(?=^##\s|\Z)"
    m = re.search(pattern, text, re.DOTALL)
    if not m:
        return None
    content = m.group(1).strip()
    return truncate_text(content, max_chars) if content else None


def extract_draft_pr_url(text: str, repo: str) -> str | None:
    if not repo:
        return None
    pattern = rf"https://github\.com/{re.escape(repo)}/pull/\d+"
    m = re.search(pattern, text)
    return m.group(0) if m else None


def short_workspace_label(workspace: str | None) -> str:
    if not workspace:
        return ""
    p = pathlib.Path(workspace)
    parts = p.parts
    if len(parts) >= 3 and parts[-2] == "wt":
        return f"{parts[-3]}/wt/{parts[-1]}"
    return p.name or workspace


def extract_trigger_envelope(body: dict[str, Any]) -> tuple[str, dict[str, Any], str | None]:
    meta = body.get("metadata") if isinstance(body.get("metadata"), dict) else {}
    raw_slug = (
        meta.get("trigger_slug")
        or body.get("trigger_slug")
        or body.get("triggerSlug")
        or body.get("type")
        or ""
    )
    slug = str(raw_slug).upper()

    data = body.get("data")
    if not isinstance(data, dict):
        data = body.get("payload") if isinstance(body.get("payload"), dict) else body

    event_id = body.get("id") or body.get("event_id") or meta.get("id")
    return slug, data, str(event_id) if event_id else None


def _composio_data(res: Any) -> dict[str, Any]:
    if not isinstance(res, dict):
        raise RuntimeError(f"composio returned unexpected response type: {type(res).__name__}")
    if res.get("successful") is False or res.get("error"):
        raise RuntimeError(f"composio error: {res.get('error') or res}")
    data = res.get("data")
    if isinstance(data, dict) and isinstance(data.get("data"), dict):
        return data["data"]
    return data if isinstance(data, dict) else {}


class SwarmClient:
    def __init__(self, base_url: str, token_path: str) -> None:
        self.base_url = base_url.rstrip("/")
        self.token_path = pathlib.Path(token_path)

    def _read_token(self) -> str:
        tok = self.token_path.read_text(encoding="utf-8").strip()
        if not tok:
            raise RuntimeError(f"swarm ui token empty at {self.token_path}")
        return tok

    def _req(
        self, method: str, path: str, body: dict[str, Any] | None = None, *,
        timeout: int = HTTP_TIMEOUT_SECS,
    ) -> Any:
        token = self._read_token()
        data = json.dumps(body, ensure_ascii=False).encode("utf-8") if body is not None else None
        headers = {"Authorization": f"Bearer {token}"}
        if data is not None:
            headers["Content-Type"] = "application/json"

        req = urllib.request.Request(
            f"{self.base_url}{path}",
            data=data,
            method=method,
            headers=headers,
        )

        try:
            with urllib.request.urlopen(req, timeout=timeout) as resp:
                raw = resp.read().decode("utf-8")
                return json.loads(raw) if raw else None
        except urllib.error.HTTPError as exc:
            detail = exc.read().decode("utf-8", errors="replace")[:300]
            raise RuntimeError(f"swarm {method} {path} returned HTTP {exc.code}: {detail}") from exc

    def begin_chat(
        self,
        *,
        cwd: str,
        role: str,
        prompt: str,
        place: dict[str, Any] | None = None,
    ) -> str:
        payload: dict[str, Any] = {
            "cwd": cwd,
            "role": role,
            "place": place if place is not None else {"kind": "new"},
            "prompt": prompt,
        }

        started = self._req("POST", "/api/chat/new", payload)
        start_id = str((started or {}).get("start") or "")
        if not start_id:
            raise RuntimeError(f"swarm /api/chat/new returned no start id: {started}")
        return start_id

    def poll_start(self, start_id: str) -> dict[str, Any]:
        qs = urllib.parse.urlencode({"id": start_id})
        res = self._req("GET", f"/api/chat/start?{qs}")
        return res if isinstance(res, dict) else {}

    def get_snapshot(self) -> dict[str, Any]:
        res = self._req("GET", "/api/snapshot")
        return res if isinstance(res, dict) else {}

    def get_flow(self) -> dict[str, Any]:
        res = self._req("GET", "/api/flow")
        return res if isinstance(res, dict) else {}

    def get_tree(self) -> dict[str, Any]:
        res = self._req("GET", "/api/tree")
        return res if isinstance(res, dict) else {}

    def list_archived_sessions(self) -> list[dict[str, Any]]:
        try:
            res = self._req("GET", "/api/sessions/archived")
        except ValueError as exc:
            raise RuntimeError("invalid archived sessions response") from exc
        sessions = res.get("sessions") if isinstance(res, dict) else None
        if not isinstance(sessions, list) or not all(isinstance(s, dict) for s in sessions):
            raise RuntimeError("invalid archived sessions response")
        return sessions

    def send_message(self, session_id: str, text: str, *, flow_followup: bool = False) -> None:
        payload = {"session": session_id, "agent": "orchestrator", "text": text}
        if flow_followup:
            payload["flow_followup"] = True
        self._req("POST", "/api/chat/send", payload, timeout=SEND_TIMEOUT_SECS)

    def resume_chat(self, session_id: str, *, flow_archived: bool = False) -> dict[str, Any]:
        # Omitting flow_archived selects a manual restart, even for the persistent Lead.
        body = {"session": session_id, "flow_archived": flow_archived}
        res = self._req("POST", "/api/chat/resume", body, timeout=RESUME_TIMEOUT_SECS)
        return res if isinstance(res, dict) else {}

    def get_rows(self, session_id: str, tail: int) -> tuple[list[dict[str, Any]], bool]:
        qs = urllib.parse.urlencode({"session": session_id, "agent": "chair", "tail": tail})
        res = self._req("GET", f"/api/rows?{qs}")
        rows = (res or {}).get("rows")
        page = (res or {}).get("page") or {}
        older = bool(page.get("older_cursor") or page.get("start_offset"))
        return (rows if isinstance(rows, list) else []), older

    def last_assistant_text(self, session_id: str, *, prior: bool = False) -> str:
        try:
            rows, _ = self.get_rows(session_id, tail=60)
        except RuntimeError as exc:
            cause = exc.__cause__
            if prior and isinstance(cause, urllib.error.HTTPError) and cause.code == 404:
                return ""
            raise
        for row in reversed(rows):
            body = row.get("body")
            if isinstance(body, dict) and body.get("kind") == "assistant":
                text = str(row.get("text") or "").strip()
                if text:
                    return text
        return ""


class ComposioClient:
    def __init__(self, composio_bin: str) -> None:
        self.composio_bin = composio_bin

    def execute(self, slug: str, payload: dict[str, Any]) -> dict[str, Any]:
        proc = subprocess.run(
            [self.composio_bin, "execute", slug, "-d", json.dumps(payload)],
            capture_output=True,
            text=True,
            timeout=SUBPROCESS_TIMEOUT_SECS,
        )
        if proc.returncode != 0:
            raise RuntimeError(
                f"composio execute {slug} failed ({proc.returncode}): {proc.stderr.strip()[:240]}"
            )

        text = proc.stdout
        start = text.find("{")
        if start < 0:
            raise RuntimeError(f"composio execute {slug} returned non-JSON output")
        return json.loads(text[start:])

    def send_slack_message(
        self, channel: str, markdown_text: str, thread_ts: str | None = None
    ) -> str | None:
        payload: dict[str, Any] = {"channel": channel, "markdown_text": markdown_text}
        if thread_ts:
            payload["thread_ts"] = thread_ts

        res = self.execute("SLACK_SEND_MESSAGE", payload)
        data = _composio_data(res)
        ts = data.get("ts") or (data.get("message") or {}).get("ts")
        if thread_ts and not ts:
            raise RuntimeError("SLACK_SEND_MESSAGE returned no message ts")
        return str(ts) if ts else None

    def fetch_slack_channel_name(self, channel: str) -> str:
        try:
            res = self.execute("SLACK_RETRIEVE_CONVERSATION_INFORMATION", {"channel": channel})
            ch = (res.get("data") or {}).get("channel") or {}
            name = ch.get("name")
            return f"#{name}" if name else channel
        except Exception:
            LOG.exception("slack channel name lookup failed for %s", channel)
            return channel

    def fetch_slack_thread_page(
        self, channel: str, root_ts: str, limit: int = 25, *, cursor: str | None = None
    ) -> tuple[list[dict[str, Any]], str | None]:
        payload: dict[str, Any] = {"channel": channel, "ts": root_ts, "limit": limit}
        if cursor:
            payload["cursor"] = cursor

        res = self.execute("SLACK_FETCH_MESSAGE_THREAD_FROM_A_CONVERSATION", payload)
        return slack_message_page(_composio_data(res), "thread")

    def fetch_slack_history_page(
        self,
        channel: str,
        limit: int = 20,
        *,
        oldest: str | None = None,
        latest: str | None = None,
        cursor: str | None = None,
    ) -> tuple[list[dict[str, Any]], str | None]:
        payload: dict[str, Any] = {"channel": channel, "limit": limit}
        if oldest:
            payload["oldest"] = oldest
        if latest:
            payload["latest"] = latest

        if cursor:
            payload["cursor"] = cursor

        res = self.execute("SLACK_FETCH_CONVERSATION_HISTORY", payload)
        return slack_message_page(_composio_data(res), "history")

    def fetch_slack_history(self, channel: str, limit: int = 8) -> list[dict[str, Any]]:
        msgs, _ = self.fetch_slack_history_page(channel, limit=limit)
        return msgs

    def fetch_linear_issue_by_key(self, identifier: str) -> dict[str, Any] | None:
        m = re.match(r"^([A-Z0-9]+)-(\d+)$", identifier)
        if not m:
            return None

        team_key, num = m.group(1), int(m.group(2))
        query = (
            "query($teamKey: String!, $num: Float!) { "
            "issues(first: 1, filter: { team: { key: { eq: $teamKey } }, number: { eq: $num } }) { "
            "nodes { id identifier title description url state { name type } } } }"
        )

        res = self.execute(
            "LINEAR_RUN_QUERY_OR_MUTATION",
            {"query_or_mutation": query, "variables": {"teamKey": team_key, "num": num}},
        )
        nodes = ((_composio_data(res)).get("issues") or {}).get("nodes") or []
        return nodes[0] if nodes else None

    def fetch_linear_labeled_issues(
        self, team_id: str, label_id: str, updated_after_iso: str
    ) -> tuple[list[dict[str, Any]], bool]:
        query = (
            "query($teamId: ID!, $labelId: ID!, $after: DateTimeOrDuration!, $cursor: String) { "
            "issues(first: 25, after: $cursor, filter: { team: { id: { eq: $teamId } }, "
            "labels: { id: { eq: $labelId } }, updatedAt: { gte: $after } }) { "
            "pageInfo { hasNextPage endCursor } "
            "nodes { id identifier title description url updatedAt team { id } "
            "state { id name type } labels { nodes { id name } } } } }"
        )

        collected: list[dict[str, Any]] = []
        cursor: str | None = None
        has_more = False

        for _ in range(MAX_LINEAR_PAGES):
            res = self.execute(
                "LINEAR_RUN_QUERY_OR_MUTATION",
                {
                    "query_or_mutation": query,
                    "variables": {
                        "teamId": team_id,
                        "labelId": label_id,
                        "after": updated_after_iso,
                        "cursor": cursor,
                    },
                },
            )

            issues_obj = (_composio_data(res)).get("issues") or {}
            nodes = issues_obj.get("nodes")
            if isinstance(nodes, list):
                collected.extend(nodes)

            page_info = issues_obj.get("pageInfo") or {}
            has_more = bool(page_info.get("hasNextPage"))
            cursor = str(page_info.get("endCursor") or "") or None
            if not has_more or not cursor:
                has_more = False
                break

        return collected, has_more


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
