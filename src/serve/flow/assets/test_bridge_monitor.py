#!/usr/bin/env python3
"""Unit tests for Slack monitoring-channel RCA intake and fail-closed thread delivery."""

from __future__ import annotations

import json
import unittest
from typing import Any
from unittest import mock

from flow_clients import slack_permalink
import flow_ctl
import flow_monitor
from test_bridge import BridgeSwarmTests, FakeComposio


class MonitorFakeComposio(FakeComposio):
    def __init__(self) -> None:
        super().__init__()
        self.channel_names: dict[str, str] = {}
        self.history_pages: dict[tuple[str, str | None], tuple[list[dict[str, Any]], str | None]] = {}
        self.threads_by_key: dict[tuple[str, str], list[dict[str, Any]]] = {}
        self.history: list[dict[str, str]] = []
        self.fail_history = False
        self.fail_thread_ts: set[str] = set()

    def fetch_slack_channel_name(self, channel: str) -> str:
        return self.channel_names.get(channel, super().fetch_slack_channel_name(channel))

    def fetch_slack_thread_page(
        self, channel: str, root_ts: str, limit: int = 25, *, cursor: str | None = None
    ) -> tuple[list[dict[str, Any]], str | None]:
        if root_ts in self.fail_thread_ts:
            raise RuntimeError("thread fetch timeout")
        if (channel, root_ts) in self.threads_by_key:
            return list(self.threads_by_key[(channel, root_ts)]), None
        return super().fetch_slack_thread_page(channel, root_ts, limit=limit, cursor=cursor)

    def fetch_slack_history_page(
        self,
        channel: str,
        limit: int = 20,
        *,
        oldest: str | None = None,
        latest: str | None = None,
        cursor: str | None = None,
    ) -> tuple[list[dict[str, Any]], str | None]:
        if self.fail_history:
            raise RuntimeError("composio error: ratelimited")

        if self.history:
            window = [
                msg for msg in reversed(self.history)
                if (not oldest or msg["ts"] > oldest) and (not latest or msg["ts"] < latest)
            ]
            start = int(cursor or 0)
            end = start + limit
            return window[start:end], str(end) if end < len(window) else None

        if (channel, cursor) in self.history_pages:
            msgs, next_cur = self.history_pages[(channel, cursor)]
            return list(msgs), next_cur
        return [], None


class BridgeMonitorTests(BridgeSwarmTests):
    def setUp(self) -> None:
        super().setUp()
        self.composio = MonitorFakeComposio()
        self.b.composio = self.composio
        self.config["swarm"]["roles"]["slack_monitor"] = "chat"
        self.config["monitor"] = {
            "enabled": True,
            "channel_ids": ["C0123456789"],
            "include_patterns": ["new spike"],
            "exclude_patterns": ["test ignore"],
            "reply_in_thread": True,
        }

    def record_alert(self, channel: str, ts: str) -> str:
        key = flow_monitor.monitor_item_key(channel, ts)
        url = slack_permalink(self.config["slack"]["workspace_url"], channel, ts)
        self.store.enqueue_lead_event(
            event_key=key, source="slack_monitor", item_key=key, title="Spike", payload=f"- Link: {url}"
        )
        event = self.store.get_lead_event(key)
        self.store.mark_lead_events_status([event["id"]], "delivered")
        return url

    def test_rich_text_list_and_attachment_blocks_extraction(self) -> None:
        sections = [
            {
                "type": "rich_text_section",
                "elements": [{"type": "text", "text": "alpha "}, {"type": "user", "user_id": "U1"}],
            },
            {"type": "rich_text_section", "elements": [{"type": "text", "text": "beta queue lag"}]},
        ]

        alert = {"type": "section", "text": {"type": "mrkdwn", "text": "New spike: worker 500s"}}
        msg = {
            "text": "",
            "blocks": [{"type": "rich_text", "elements": [{"type": "rich_text_list", "elements": sections}]}],
            "attachments": [{"blocks": [alert]}],
        }

        extracted = flow_monitor.extract_slack_message_text(msg)
        self.assertIn("alpha <@U1>\nbeta queue lag", extracted)
        self.assertIn("New spike: worker 500s", extracted)

    def test_monitor_matches_markdown_block_despite_fallback_text(self) -> None:
        ch, ts = "C0123456789", "1797213618.104159"
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        spike = {
            "ts": ts, "bot_id": "B1", "text": "See details",
            "blocks": [{"type": "markdown", "text": "New spike: API"}],
        }
        self.composio.history_pages[(ch, None)] = ([spike], None)
        self.composio.threads_by_key[(ch, ts)] = [spike]
        self.assertEqual(self.b.run_monitor_poll_once(), 1)
        self.assertIn("New spike: API", self.swarm.started[0]["prompt"])

    def test_monitor_seeding_pagination_filtering_and_retry(self) -> None:
        ch = "C0123456789"
        self.composio.channel_names[ch] = "#alerts"
        watermark = flow_monitor.monitor_last_ts_key(ch)

        # A failed first history read must NOT mark the channel seeded.
        self.composio.fail_history = True
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        self.assertIsNone(self.store.get_meta(watermark))

        self.composio.fail_history = False
        self.composio.history_pages[(ch, None)] = (
            [{"bot_id": "B1", "subtype": "bot_message", "text": "New spike: old", "ts": "1797100000.000100"}],
            None,
        )
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        self.assertEqual(self.store.get_meta(watermark), "1797100000.000100")
        self.assertEqual(len(self.swarm.started), 0)

        # An incomplete window must not move the watermark past unseen alerts.
        self.composio.history_pages[(ch, None)] = (
            [{"text": "Recovered", "ts": "1797200000.000100"}], "more"
        )
        self.composio.history_pages[(ch, "more")] = ([], "more")
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        self.assertEqual(self.store.get_meta(watermark), "1797100000.000100")

        # Pagination + exclude_patterns (with real matching root thread) + blocks-only retry.
        spike_ts = "1797213618.104159"
        excluded_ts = "1797213620.000001"
        blocks_only_ts = "1797213625.000001"

        self.composio.history_pages[(ch, None)] = (
            [
                {"bot_id": "B1", "subtype": "bot_message", "text": "Recovered: ok", "ts": "1797213700.000001"},
                {"bot_id": "B1", "subtype": "bot_message", "text": "", "ts": blocks_only_ts},
            ],
            "cursor-p2",
        )

        self.composio.history_pages[(ch, "cursor-p2")] = (
            [
                {"bot_id": "B1", "subtype": "bot_message", "text": "New spike: test ignore", "ts": excluded_ts},
                {"bot_id": "B1", "subtype": "bot_message", "text": "See details", "ts": spike_ts},
            ],
            None,
        )

        self.composio.threads_by_key[(ch, excluded_ts)] = [
            {"bot_id": "B1", "ts": excluded_ts, "text": "New spike: test ignore"}
        ]

        details = "*Impacted services:* api-prod (700 logs)\n<https://dash.cloudflare.com/acc/q1?a=1&amp;b=2|Saved query>"
        self.composio.threads_by_key[(ch, spike_ts)] = [
            {
                "bot_id": "B1",
                "ts": spike_ts,
                "text": "New spike: llm failures",
                "blocks": [{"type": "section", "text": {"type": "mrkdwn", "text": details}}],
            }
        ]

        self.composio.threads_by_key[(ch, blocks_only_ts)] = [
            {
                "bot_id": "B1",
                "ts": blocks_only_ts,
                "text": "",
                "blocks": [{"type": "section", "text": {"type": "mrkdwn", "text": "New spike: blocks only"}}],
            }
        ]

        # Thread timeout on blocks-only bot alert holds watermark so next poll retries it.
        self.composio.fail_thread_ts.add(blocks_only_ts)
        self.assertEqual(self.b.run_monitor_poll_once(), 1)
        self.assertEqual(self.store.get_meta(watermark), excluded_ts)

        self.composio.fail_thread_ts.clear()
        root = self.composio.threads_by_key.pop((ch, blocks_only_ts))
        self.composio.threads_by_key[(ch, blocks_only_ts)] = []
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        self.assertEqual(self.store.get_meta(watermark), excluded_ts)

        self.composio.threads_by_key[(ch, blocks_only_ts)] = root
        self.assertEqual(self.b.run_monitor_poll_once(), 1)
        self.assertEqual(self.store.get_meta(watermark), "1797213700.000001")
        self.assertEqual(self.b.run_monitor_poll_once(), 0)

        lead_prompt = self.swarm.started[0]["prompt"]
        self.assertIn("slack-monitor.md", lead_prompt)
        self.assertIn("https://dash.cloudflare.com/acc/q1?a=1&b=2", lead_prompt)
        self.assertNotIn("test ignore", lead_prompt)

    def test_monitor_catches_up_across_polls_without_skipping_live_alerts(self) -> None:
        ch = "C0123456789"
        history = self.composio.history
        history.append({"ts": "1797200000.000001", "text": "New spike: old"})
        self.assertEqual(self.b.run_monitor_poll_once(), 0)

        def append(index: int, text: str) -> None:
            ts = f"{1797200000 + index}.000001"
            msg = {"ts": ts, "text": text, "user": "U1"}
            history.append(msg)
            self.composio.threads_by_key[(ch, ts)] = [msg]

        append(1, "New spike: first")
        for i in range(2, 101):
            append(i, "Recovered")
        append(101, "New spike: last")
        self.assertEqual(self.b.run_monitor_poll_once(), 1)
        append(102, "New spike: live")

        self.assertEqual(self.b.run_monitor_poll_once(), 1)
        self.assertEqual(self.b.run_monitor_poll_once(), 1)
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        for index in (1, 101, 102):
            key = flow_monitor.monitor_item_key(ch, history[index]["ts"])
            self.assertIsNotNone(self.store.get_lead_event(key))

    def _poll_during_config_change(self, updated: str) -> int:
        config = self.root / "config.json"
        self.b.config_path = config
        config.write_text(json.dumps(self.config), encoding="utf-8")
        fetch = self.composio.fetch_slack_thread_page

        def read_thread(channel: str, ts: str):
            config.write_text(updated, encoding="utf-8")
            return fetch(channel, ts)

        with mock.patch.object(self.composio, "fetch_slack_thread_page", read_thread):
            return self.b.run_monitor_poll_once()

    def test_monitor_skips_removed_channel_and_filtered_alert_without_privacy_latch(self) -> None:
        ch = "C0123456789"
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        cases = [
            ("1797213618.104159", {"exclude_patterns": ["outage"], "reply_in_thread": False}),
            ("1797213619.104159", {"channel_ids": ["C0OTHER"]}),
        ]
        for ts, change in cases:
            with self.subTest(change=change):
                spike = {"ts": ts, "text": "New spike: outage"}
                self.composio.history.append(spike)
                self.composio.threads_by_key[(ch, ts)] = [spike]
                key = flow_monitor.monitor_item_key(ch, ts)
                monitor = {**self.config["monitor"], **change}
                updated = json.dumps({**self.config, "monitor": monitor})
                self.assertEqual(self._poll_during_config_change(updated), 0)
                self.assertIsNone(self.store.get_lead_event(key))
                self.assertIsNone(self.store.get_meta(flow_monitor.monitor_private_meta_key(key)))

    def test_monitor_keeps_alert_when_fresh_settings_are_unreadable(self) -> None:
        ch, ts = "C0123456789", "1797213618.104159"
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        spike = {"ts": ts, "text": "New spike: outage"}
        self.composio.history.append(spike)
        self.composio.threads_by_key[(ch, ts)] = [spike]
        for invalid in ("{", "[]", '{"monitor":[1]}'):
            self.assertEqual(self._poll_during_config_change(invalid), 0)
        self.assertIsNone(self.store.get_lead_event(flow_monitor.monitor_item_key(ch, ts)))
        self.b.config_path.write_text(json.dumps(self.config), encoding="utf-8")
        self.assertEqual(self.b.run_monitor_poll_once(), 1)
        self.assertIn("- Delivery: Auto-post", self.swarm.started[0]["prompt"])

    def test_private_monitor_cannot_publish_when_settings_change(self) -> None:
        ch = "C0123456789"
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        cases = [(False, True, True), (True, False, True), (True, True, False)]
        for index, (at_intake, at_enqueue, at_delivery) in enumerate(cases, start=1):
            ts = f"179721400{index}.000001"
            self.config["monitor"]["reply_in_thread"] = at_intake
            spike = {"ts": ts, "text": "New spike: outage", "bot_id": "B1"}
            self.composio.history_pages[(ch, None)] = ([spike], None)
            self.composio.threads_by_key[(ch, ts)] = [spike]
            monitor = {**self.config["monitor"], "reply_in_thread": at_enqueue}
            self.assertEqual(self._poll_during_config_change(json.dumps({**self.config, "monitor": monitor})), 1)

            flow_ctl.spawn_chat(
                self.config, self.store, self.swarm, source="slack_monitor",
                item_key=flow_monitor.monitor_item_key(ch, ts), title="Monitor", role="chat", prompt_text="RCA",
                source_url=slack_permalink(self.config["slack"]["workspace_url"], ch, ts),
            )
            self.config["monitor"]["reply_in_thread"] = at_delivery
            self.b.config_path.write_text(json.dumps(self.config), encoding="utf-8")
            self.swarm.replies[f"sess-{len(self.swarm.started)}"] = "ACTION: RCA_ONLY\n\n## Thread Reply\nPrivate."
            before = len(self.composio.sent_slack)
            self.b.poll_completions_once(now_unix_secs=1797214800 + index)
            self.assertEqual(len(self.composio.sent_slack), before + 1)
            self.assertEqual(self.composio.sent_slack[-1]["channel"], "D_SELF")
            self.assertFalse(any(m["channel"] == ch for m in self.composio.sent_slack))

    def test_monitor_delivery_fail_closed_and_privacy_latches(self) -> None:
        ch = "C0123456789"
        spike_ts = "1797213618.104159"
        item_key = flow_monitor.monitor_item_key(ch, spike_ts)

        flow_ctl.spawn_chat(
            self.config,
            self.store,
            self.swarm,
            source="slack_monitor",
            item_key=item_key,
            title="Monitor #alerts: llm failures",
            role="chat",
            prompt_text="Run RCA",
            source_url=self.record_alert(ch, spike_ts),
        )
        self.b.poll_completions_once(now_unix_secs=1797213800)

        self.swarm.replies["sess-1"] = (
            "ACTION: RCA_AND_DRAFT_PR\n\n"
            "## Thread Reply\n"
            "*What broke:* api-prod hit 429 burst. Next action: check limits.\n\n"
            "## Draft PR\nhttps://github.com/acme/demo/pull/3001\n\n"
            "  ## Verification\nPRIVATE_VERIFY_ONLY_MARKER"
        )
        self.assertEqual(self.b.poll_completions_once(now_unix_secs=1797213900), 1)
        posted = self.composio.sent_slack[-1]
        self.assertEqual((posted["channel"], posted["thread_ts"]), (ch, spike_ts))
        self.assertIn("api-prod hit 429 burst", posted["text"])
        self.assertIn("https://github.com/acme/demo/pull/3001", posted["text"])
        self.assertNotIn("PRIVATE_VERIFY_ONLY_MARKER", posted["text"])

        # Follow-up from another source latches the chat private so it never posts back to the alert thread.
        flow_ctl.followup_chat(
            self.store,
            self.swarm,
            session_id="sess-1",
            source="slack_mention",
            item_key="slack_mention:C9999999999:1:2",
            message_text="Check extra note",
        )
        self.swarm.replies["sess-1"] = "ACTION: RCA_ONLY\n\n## Thread Reply\nPrivate follow-up."
        self.assertEqual(self.b.poll_completions_once(now_unix_secs=1797213950), 1)
        self.assertEqual(self.composio.sent_slack[-1]["channel"], "D_SELF")

        # Missing ## Thread Reply, NEEDS_INPUT, error chair, and unlisted valid channel ID all stay in self-DM.
        for idx, (key, reply, state) in enumerate([
            (flow_monitor.monitor_item_key(ch, "1797214000.000001"), "ACTION: NEEDS_INPUT\n\n## Thread Reply\nPrivate.", "done"),
            (flow_monitor.monitor_item_key(ch, "1797214050.000001"), "ACTION: RCA_ONLY\nACTION: NEEDS_INPUT\n## Thread Reply\nPrivate.", "done"),
            (flow_monitor.monitor_item_key(ch, "1797214100.000001"), "ACTION: RCA_ONLY\n\n## Verification\nRaw secret.", "done"),
            (flow_monitor.monitor_item_key(ch, "1797214200.000001"), "ACTION: RCA_ONLY\n\n## Thread Reply\nErr.", "error"),
            (flow_monitor.monitor_item_key("C0UNLISTED1", "1797214300.000001"), "ACTION: RCA_ONLY\n\n## Thread Reply\nUnlisted.", "done"),
        ], start=2):
            _, channel, ts = key.split(":")
            flow_ctl.spawn_chat(
                self.config, self.store, self.swarm, source="slack_monitor",
                item_key=key, title=f"Monitor {idx}", role="chat", prompt_text="RCA",
                source_url=self.record_alert(channel, ts),
            )

            sid = f"sess-{idx}"
            self.swarm.snapshot["agents"][sid] = [{"id": "orchestrator", "alive": True, "state": state}]
            self.swarm.replies[sid] = reply
            self.assertEqual(self.b.poll_completions_once(now_unix_secs=1797214400 + idx), 1)
            self.assertEqual(self.composio.sent_slack[-1]["channel"], "D_SELF")
            self.assertIsNone(self.composio.sent_slack[-1]["thread_ts"])

        # RCA_ONLY mentioning an older regression PR without RCA_AND_DRAFT_PR does not attach draft_pr_url.
        rca_ts = "1797214500.000001"
        rca_key = flow_monitor.monitor_item_key(ch, rca_ts)
        flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="slack_monitor",
            item_key=rca_key, title="Monitor outage", role="chat", prompt_text="RCA",
            source_url=self.record_alert(ch, rca_ts),
        )

        self.swarm.replies["sess-7"] = (
            "ACTION: RCA_ONLY\n\n## Thread Reply\nUpstream 503.\n\n"
            "## Draft PR\nhttps://github.com/acme/demo/pull/1234\n\n"
            "  ## Verification\nPrivate query results."
        )
        self.assertEqual(self.b.poll_completions_once(now_unix_secs=1797214600), 1)
        self.assertIsNone(self.store.get_thread(rca_key)["draft_pr_url"])
        self.assertEqual(self.composio.sent_slack[-1]["channel"], ch)
        self.assertNotIn("Private query results", self.composio.sent_slack[-1]["text"])

        # ACTION: SKIP marks skipped and sends no message.
        skip_key = flow_monitor.monitor_item_key(ch, "1797214700.000001")
        before_sent = len(self.composio.sent_slack)
        flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="slack_monitor",
            item_key=skip_key, title="Monitor dup", role="chat", prompt_text="RCA",
        )
        self.swarm.replies["sess-8"] = "ACTION: SKIP\nDuplicate of earlier spike."
        self.assertEqual(self.b.poll_completions_once(now_unix_secs=1797214800), 0)
        self.assertEqual(self.store.get_thread(skip_key)["status"], "skipped")
        self.assertEqual(len(self.composio.sent_slack), before_sent)


if __name__ == "__main__":
    unittest.main()
