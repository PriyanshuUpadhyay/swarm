#!/usr/bin/env python3
"""Unit tests for Slack monitoring-channel RCA intake and fail-closed thread delivery."""

from __future__ import annotations

import pathlib
import tempfile
import unittest
from typing import Any

import bridge
import flow_ctl
from test_bridge import FakeComposio, FakeGitHub, FakeSwarm


class MonitorFakeComposio(FakeComposio):
    def __init__(self) -> None:
        super().__init__()
        self.channel_names: dict[str, str] = {}
        self.history_by_channel: dict[str, list[dict[str, Any]]] = {}
        self.threads_by_key: dict[tuple[str, str], list[dict[str, Any]]] = {}

    def fetch_slack_channel_name(self, channel: str) -> str:
        return self.channel_names.get(channel, super().fetch_slack_channel_name(channel))

    def fetch_slack_thread(self, channel: str, root_ts: str, limit: int = 25) -> list[dict[str, Any]]:
        if (channel, root_ts) in self.threads_by_key:
            return list(self.threads_by_key[(channel, root_ts)])
        return super().fetch_slack_thread(channel, root_ts, limit=limit)

    def fetch_slack_history(self, channel: str, limit: int = 8) -> list[dict[str, Any]]:
        if channel in self.history_by_channel:
            return list(self.history_by_channel[channel])
        return super().fetch_slack_history(channel, limit=limit)


class BridgeMonitorTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = tempfile.TemporaryDirectory()
        self.root = pathlib.Path(self.tmp.name)
        self.prompts = pathlib.Path(__file__).resolve().parent / "prompts"

        self.config: dict[str, Any] = {
            "pause_file": str(self.root / "paused"),
            "prompts_dir": str(self.prompts),
            "swarm": {
                "project_cwd": "/tmp/work/demo/wt/main",
                "start_timeout_secs": 90,
                "roles": {
                    "slack_mention": "chat",
                    "linear": "build",
                    "github_pr": "chat",
                    "slack_monitor": "chat",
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
            "linear": {"enabled": False, "team_id": "", "label_id": "", "label_name": "ready-for-agent"},
            "github": {
                "enabled": False,
                "repo": "acme/demo",
                "base_branch": "main",
                "username": "alexdev",
                "trigger_on_review_requested": True,
                "trigger_on_assigned": True,
            },
            "monitor": {
                "enabled": True,
                "channel_ids": ["C0BQULE3LAY"],
                "include_patterns": ["new spike"],
                "exclude_patterns": ["test ignore"],
                "reply_in_thread": True,
            },
        }

        self.store = bridge.Store(self.root / "state.sqlite")
        self.swarm = FakeSwarm()
        self.composio = MonitorFakeComposio()
        self.github = FakeGitHub()
        self.b = bridge.Bridge(
            self.config, self.store, self.swarm, self.composio, self.github, "test-webhook-secret"
        )

    def tearDown(self) -> None:
        self.store.close()
        self.tmp.cleanup()

    def test_monitor_channel_seeding_filtering_blocks_and_thread_delivery(self) -> None:
        ch = "C0BQULE3LAY"
        self.composio.channel_names[ch] = "#cf-monitoring"
        self.composio.history_by_channel[ch] = [
            {
                "bot_id": "B0BRKB37DR6",
                "subtype": "bot_message",
                "text": "🚨 1 new observability spike New spike: old alert",
                "ts": "1797100000.000100",
            },
        ]

        # First poll seeds existing history without triggering RCAs.
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        self.assertEqual(self.store.get_meta(f"monitor_seeded:{ch}"), "1")
        self.assertEqual(len(self.swarm.started), 0)

        # Second poll sees Still firing, Recovered, excluded, and one matching New spike.
        spike_ts = "1797213618.104159"
        self.composio.history_by_channel[ch] = [
            {
                "bot_id": "B0BRKB37DR6",
                "subtype": "bot_message",
                "text": "✅ 1 observability alert recovered Recovered: llm call failures",
                "ts": "1797213700.000001",
            },
            {
                "bot_id": "B0BRKB37DR6",
                "subtype": "bot_message",
                "text": "⚠️ 1 observability alert is still firing Still firing: all errors",
                "ts": "1797213650.000001",
            },
            {
                "bot_id": "B0BRKB37DR6",
                "subtype": "bot_message",
                "text": "🚨 1 new observability spike New spike: test ignore synthetic",
                "ts": "1797213620.000001",
            },
            {
                "bot_id": "B0BRKB37DR6",
                "subtype": "bot_message",
                "text": "🚨 1 new observability spike New spike: llm call failures — 790 logs in 60m",
                "ts": spike_ts,
            },
        ]
        self.composio.threads_by_key[(ch, spike_ts)] = [
            {
                "bot_id": "B0BRKB37DR6",
                "subtype": "bot_message",
                "text": "🚨 1 new observability spike New spike: llm call failures — 790 logs in 60m",
                "ts": spike_ts,
                "blocks": [
                    {
                        "type": "section",
                        "text": {
                            "type": "mrkdwn",
                            "text": (
                                "*Impacted services:* dataplane-prod (700 logs, 40 DO instances)\n"
                                "<https://dash.cloudflare.com/acc/observability/queries/q1?a=1&amp;b=2|Open saved query>"
                            ),
                        },
                    }
                ],
            }
        ]

        self.assertEqual(self.b.run_monitor_poll_once(), 1)
        self.assertEqual(len(self.swarm.started), 1)
        lead_prompt = self.swarm.started[0]["prompt"]
        self.assertIn("slack-monitor.md", lead_prompt)
        self.assertIn("dataplane-prod (700 logs, 40 DO instances)", lead_prompt)
        self.assertIn("https://dash.cloudflare.com/acc/observability/queries/q1?a=1&b=2", lead_prompt)
        self.assertEqual(self.b.run_monitor_poll_once(), 0)

        # Spawn RCA worker chat and verify thread reply + Draft PR delivery.
        item_key = f"slack_monitor:{ch}:{spike_ts}"
        flow_ctl.spawn_chat(
            self.config,
            self.store,
            self.swarm,
            source="slack_monitor",
            item_key=item_key,
            title="Monitor #cf-monitoring: llm call failures",
            role="chat",
            prompt_text="Run RCA",
            source_url=f"https://acme.slack.com/archives/{ch}/p{spike_ts.replace('.', '')}",
        )
        self.b.poll_completions_once(now_unix_secs=1797213800)

        self.swarm.replies["sess-2"] = (
            "ACTION: RCA_AND_DRAFT_PR\n\n"
            "## Thread Reply\n"
            "*What broke:* dataplane-prod hit 429 burst after rollup flush.\n"
            "*Root cause:* Missing per-DO jitter.\n\n"
            "## Draft PR\nhttps://github.com/acme/demo/pull/3001\n\n"
            "## Verification\nAll tests passed."
        )
        self.assertEqual(self.b.poll_completions_once(now_unix_secs=1797213900), 1)
        self.assertEqual(len(self.composio.sent_slack), 1)
        posted = self.composio.sent_slack[0]
        self.assertEqual(posted["channel"], ch)
        self.assertEqual(posted["thread_ts"], spike_ts)
        self.assertIn("dataplane-prod hit 429 burst", posted["text"])
        self.assertIn("https://github.com/acme/demo/pull/3001", posted["text"])
        self.assertEqual(self.store.get_thread(item_key)["draft_pr_url"], "https://github.com/acme/demo/pull/3001")

        # NEEDS_INPUT and non-allowlisted channels must fail closed to private self-DM, never public Slack.
        needs_key = f"slack_monitor:{ch}:1797214000.000001"
        flow_ctl.spawn_chat(
            self.config,
            self.store,
            self.swarm,
            source="slack_monitor",
            item_key=needs_key,
            title="Monitor #cf-monitoring: all errors",
            role="chat",
            prompt_text="Run RCA 2",
        )
        self.swarm.replies["sess-3"] = (
            "ACTION: NEEDS_INPUT\n\n## Summary\nMissing Cloudflare token.\n\n## Draft PR\nNone"
        )
        self.assertEqual(self.b.poll_completions_once(now_unix_secs=1797214100), 1)
        dm = self.composio.sent_slack[-1]
        self.assertEqual(dm["channel"], "D_SELF")
        self.assertIsNone(dm["thread_ts"])

        # RCA_ONLY mentioning an older regression PR must NOT record it as draft_pr_url when ## Draft PR is None.
        rca_only_key = f"slack_monitor:{ch}:1797214200.000001"
        flow_ctl.spawn_chat(
            self.config,
            self.store,
            self.swarm,
            source="slack_monitor",
            item_key=rca_only_key,
            title="Monitor #cf-monitoring: upstream outage",
            role="chat",
            prompt_text="Run RCA 3",
        )
        self.swarm.replies["sess-4"] = (
            "ACTION: RCA_ONLY\n\n"
            "## Thread Reply\n"
            "Upstream 503 burst; unrelated to https://github.com/acme/demo/pull/1234.\n\n"
            "## Draft PR\nNone"
        )
        self.assertEqual(self.b.poll_completions_once(now_unix_secs=1797214300), 1)
        self.assertIsNone(self.store.get_thread(rca_only_key)["draft_pr_url"])
        self.assertEqual(self.composio.sent_slack[-1]["channel"], ch)
        self.assertEqual(self.composio.sent_slack[-1]["thread_ts"], "1797214200.000001")

        # Fail-closed allowlist: channel not in monitor.channel_ids falls back to self-DM.
        unlisted_key = "slack_monitor:C_UNLISTED:1797214400.000001"
        flow_ctl.spawn_chat(
            self.config,
            self.store,
            self.swarm,
            source="slack_monitor",
            item_key=unlisted_key,
            title="Monitor unlisted",
            role="chat",
            prompt_text="Run RCA 4",
        )
        self.swarm.replies["sess-5"] = "ACTION: RCA_ONLY\n\n## Thread Reply\nFindings."
        self.assertEqual(self.b.poll_completions_once(now_unix_secs=1797214500), 1)
        self.assertEqual(self.composio.sent_slack[-1]["channel"], "D_SELF")
        self.assertIsNone(self.composio.sent_slack[-1]["thread_ts"])


if __name__ == "__main__":
    unittest.main()
