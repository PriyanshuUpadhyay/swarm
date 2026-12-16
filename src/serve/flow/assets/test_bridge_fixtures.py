"""Reusable fakes and setup for the deterministic Flow bridge tests."""

from __future__ import annotations

import base64
import hashlib
import hmac
import pathlib
import tempfile
import unittest
from typing import Any

import bridge


def sign_headers(secret: str, wid: str, ts: int, body: bytes) -> dict[str, str]:
    payload = f"{wid}.{ts}.".encode("utf-8") + body
    sig = base64.b64encode(hmac.new(secret.encode("utf-8"), payload, hashlib.sha256).digest()).decode(
        "ascii"
    )
    return {
        "webhook-id": wid,
        "webhook-timestamp": str(ts),
        "webhook-signature": f"v1,{sig}",
    }


def saved_session(sid: str, cwd: str | pathlib.Path) -> dict[str, str]:
    return {"id": sid, "cwd": str(cwd), "chair_provider": "pi", "chair_id": f"saved-{sid}"}


class FakeSwarm:
    def __init__(self) -> None:
        self.started: list[dict[str, Any]] = []
        self.sent_messages: list[dict[str, Any]] = []
        self.resumed: list[str] = []
        self.starts_state: dict[str, dict[str, Any]] = {}
        self.snapshot: dict[str, Any] = {"agents": {}, "sessions": []}
        self.replies: dict[str, str] = {}

    def begin_chat(
        self,
        *,
        cwd: str,
        role: str,
        prompt: str,
        place: dict[str, Any] | None = None,
    ) -> str:
        start_id = f"start-{len(self.started) + 1}"
        sid = f"sess-{len(self.started) + 1}"
        self.started.append({"start_id": start_id, "cwd": cwd, "role": role, "prompt": prompt, "place": place})
        self.starts_state[start_id] = {
            "done": {
                "state": "completed",
                "session": sid,
                "workspace": f"/tmp/work/demo/wt/task-{len(self.started)}",
            }
        }
        self.snapshot.setdefault("sessions", []).append({**saved_session(sid, cwd), "workspace": cwd})
        self.snapshot.setdefault("agents", {})[sid] = [{"id": "orchestrator", "alive": True, "state": "working"}]
        return start_id

    def poll_start(self, start_id: str) -> dict[str, Any]:
        return self.starts_state.get(start_id, {})

    def get_snapshot(self) -> dict[str, Any]:
        return self.snapshot

    def send_message(self, session_id: str, text: str, agent: str = "orchestrator") -> None:
        self.sent_messages.append({"session": session_id, "agent": agent, "text": text})

    def resume_chat(self, session_id: str) -> dict[str, Any]:
        self.resumed.append(session_id)
        self.snapshot["agents"][session_id] = [{"id": "orchestrator", "alive": True, "state": "done"}]
        return {"session": session_id}

    def last_assistant_text(self, session_id: str) -> str:
        return self.replies.get(session_id, "")


class FakeComposio:
    def __init__(self) -> None:
        self.sent_slack: list[dict[str, Any]] = []
        self.linear_issues: list[dict[str, Any]] = []
        self.thread_messages: list[dict[str, Any]] = []

    def send_slack_message(
        self, channel: str, markdown_text: str, thread_ts: str | None = None
    ) -> str | None:
        ts = f"1700000.{len(self.sent_slack) + 1}"
        self.sent_slack.append({"channel": channel, "text": markdown_text, "thread_ts": thread_ts, "ts": ts})
        return ts

    def fetch_slack_channel_name(self, channel: str) -> str:
        return "#eng"

    def fetch_slack_thread_page(
        self, channel: str, root_ts: str, limit: int = 25, *, cursor: str | None = None
    ) -> tuple[list[dict[str, Any]], str | None]:
        return list(self.thread_messages), None

    def fetch_slack_history(self, channel: str, limit: int = 8) -> list[dict[str, Any]]:
        return list(self.thread_messages)

    def fetch_linear_issue_by_key(self, identifier: str) -> dict[str, Any] | None:
        return {
            "id": "lin-99",
            "identifier": identifier,
            "title": "Fix timeout",
            "description": "Timeout bug details",
            "url": f"https://linear.app/acme/issue/{identifier}",
            "state": {"name": "In Progress", "type": "started"},
        }

    def fetch_linear_labeled_issues(
        self, team_id: str, label_id: str, updated_after_iso: str
    ) -> tuple[list[dict[str, Any]], bool]:
        matched = [
            iss
            for iss in self.linear_issues
            if not iss.get("updatedAt") or str(iss["updatedAt"]) >= updated_after_iso
        ]
        return matched, False


class FakeGitHub:
    def __init__(self) -> None:
        self.prs: list[dict[str, Any]] = []

    def list_my_prs(self, review_requested: bool, assigned: bool) -> list[dict[str, Any]]:
        return list(self.prs)

    def view_pr(self, number: int) -> tuple[dict[str, Any] | None, str | None]:
        for pr in self.prs:
            if int(pr.get("number") or 0) == number:
                return {"state": "OPEN", **pr}, None
        return (
            {
                "number": number,
                "title": f"PR title {number}",
                "state": "OPEN",
                "url": f"https://github.com/acme/demo/pull/{number}",
                "author": {"login": "teammate"},
                "baseRefName": "develop",
                "headRefName": f"feat/pr-{number}",
                "headRefOid": f"head{number:08d}abcd",
                "isDraft": False,
                "body": "PR context body",
            },
            None,
        )


def make_pr(
    number: int,
    oid: str,
    *,
    title: str = "",
    base_ref: str = "develop",
    head_ref: str = "feat/work",
    is_draft: bool = False,
) -> dict[str, Any]:
    return {
        "number": number,
        "title": title or f"Fix issue #{number}",
        "url": f"https://github.com/acme/demo/pull/{number}",
        "author": {"login": "alice"},
        "baseRefName": base_ref,
        "headRefName": head_ref,
        "headRefOid": oid,
        "body": "PR description.",
        "isDraft": is_draft,
        "_reasons": ["review_requested"],
    }


class BridgeTestCase(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        self.prompts = pathlib.Path(__file__).resolve().parent / "prompts"

        self.config: dict[str, Any] = {
            "pause_file": str(self.root / "paused"),
            "prompts_dir": str(self.prompts),
            "swarm": {
                "project_cwd": str(self.root),
                "start_timeout_secs": 90,
                "max_concurrent_chats": 3,
                "roles": {
                    "slack_mention": "chat",
                    "linear": "build",
                    "github_pr": "chat",
                },
            },

            "slack": {
                "enabled": True,
                "team_id": "T_ACME",
                "workspace_url": "https://acme.slack.com",
                "user_id": "U_OWNER",
                "mention_names": ["alex"],
                "draft_dm_channel_id": "D_SELF",
                "ignore_channels": ["D_SELF"],
                "channel_allowlist": [],
                "ignore_own_messages": False,
                "deliver_to_draft_dm": True,
            },

            "linear": {
                "enabled": True,
                "team_id": "team-eng",
                "label_id": "lbl-ready",
                "label_name": "ready-for-agent",
            },

            "github": {
                "enabled": True,
                "repo": "acme/demo",
                "base_branch": "develop",
                "username": "alexdev",
                "trigger_on_review_requested": True,
                "trigger_on_assigned": True,
                "ignore_drafts": True,
                "ignore_release_prs": True,
                "ignore_head_branches": ["develop", "main", "master"],
                "ignore_title_patterns": ["^FF to ", r"^Release\b"],
                "debounce_secs": 60,
                "debounce_max_secs": 300,
            },
        }

        self.store = bridge.Store(self.root / "state.sqlite")
        self.swarm = FakeSwarm()
        self.composio = FakeComposio()
        self.github = FakeGitHub()
        self.secret = "test-webhook-secret"
        self.b = bridge.Bridge(
            self.config, self.store, self.swarm, self.composio, self.github, self.secret
        )

    def tearDown(self) -> None:
        fk_errors = self.store._conn.execute("PRAGMA foreign_key_check").fetchall()
        self.assertEqual(fk_errors, [])
        self.store.close()
        self.tmp.cleanup()


class DispatchCase(BridgeTestCase):
    def mention(self, ts: str, thread: str = "", now: int = 1000) -> dict[str, Any]:
        return self.b.process_trigger(
            "SLACK_CHANNEL_MESSAGE_RECEIVED",
            {
                "channel": "C123",
                "user": "UTEAM",
                "team": "T_ACME",
                "ts": ts,
                "thread_ts": thread or ts,
                "text": f"alex note {ts}",
            },
            now_unix_secs=now,
        )

    def thread(self, ts: str, alive: bool = True) -> None:
        self.store.save_thread(
            item_key=f"slack_mention:C123:{ts}",
            source="slack_mention",
            swarm_session_id=ts,
            delivery_scope=self.b.delivery_scope(),
            status="open" if alive else "replied",
        )
        self.swarm.snapshot["sessions"].append(saved_session(ts, self.root))
        self.swarm.snapshot["agents"][ts] = [{"id": "orchestrator", "alive": alive, "state": "done"}]

    def restart(self) -> None:
        self.store.close()
        self.store = bridge.Store(self.root / "state.sqlite")
        self.b = bridge.Bridge(
            self.config, self.store, self.swarm, self.composio, self.github, self.secret
        )
