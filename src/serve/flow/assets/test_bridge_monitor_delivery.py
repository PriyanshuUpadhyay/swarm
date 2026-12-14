"""Public Slack RCA delivery across incomplete writes and private follow-ups."""

from __future__ import annotations

import unittest
from unittest import mock

import bridge
import flow_ctl
import flow_monitor
import test_bridge_monitor


class MonitorDeliveryTests(unittest.TestCase):
    def setUp(self) -> None:
        fixture = test_bridge_monitor.BridgeMonitorTests()
        fixture.setUp()
        self.addCleanup(fixture.tearDown)
        self.b = fixture.b
        self.channel = "C0123456789"
        self.ts = "1797213618.104159"
        self.key = flow_monitor.monitor_item_key(self.channel, self.ts)
        flow_ctl.spawn_chat(
            self.b.config, self.b.store, self.b.swarm, source="slack_monitor",
            item_key=self.key, title="Monitor outage", role="chat", prompt_text="Run RCA",
        )

    def test_public_prose_ends_at_indented_verification(self) -> None:
        self.b.swarm.replies["sess-1"] = (
            "ACTION: RCA_ONLY\n## Thread Reply\nNext action: retry later.\n"
            "  ## Verification\nPRIVATE_LOG"
        )
        self.assertEqual(self.b.poll_completions_once(), 1)
        post = self.b.composio.sent_slack[0]
        self.assertEqual((post["channel"], post["thread_ts"]), (self.channel, self.ts))
        self.assertIn("Next action: retry later.", post["text"])
        self.assertNotIn("PRIVATE_LOG", post["text"])

    def _private_followup(self) -> None:
        flow_ctl.followup_chat(
            self.b.store, self.b.swarm, session_id="sess-1", source="slack_mention",
            item_key="slack_mention:C9999999999:1:2", message_text="Check private notes",
        )

    def _check_private_delivery(self) -> None:
        self.b.swarm.replies["sess-1"] = "ACTION: RCA_ONLY\n## Thread Reply\nPrivate notes."
        self.b.poll_completions_once()
        self.assertEqual({post["channel"] for post in self.b.composio.sent_slack}, {"D_SELF"})

    def test_private_followup_before_start_poll(self) -> None:
        self._private_followup()
        self._check_private_delivery()

    def test_private_followup_response_lost_after_attachment(self) -> None:
        self.b.poll_completions_once()
        with mock.patch.object(self.b.swarm, "send_message", side_effect=TimeoutError):
            with self.assertRaises(TimeoutError):
                self._private_followup()
        self._check_private_delivery()

    def _interrupted_post(self, error: type[BaseException]):
        self.b.swarm.replies["sess-1"] = "ACTION: RCA_ONLY\n## Thread Reply\nRecovered."
        send = self.b.composio.send_slack_message

        def post_then_interrupt(channel: str, text: str, thread_ts: str) -> None:
            send(channel, text, thread_ts=thread_ts)
            raise error("Slack accepted the post but the response was lost")

        return mock.patch.object(self.b.composio, "send_slack_message", post_then_interrupt)

    def _restart_bridge(self) -> None:
        old = self.b
        store = bridge.Store(old.store.db_path)
        self.addCleanup(store.close)
        self.b = bridge.Bridge(old.config, store, old.swarm, old.composio, old.github, old.webhook_secret)

    def test_lost_post_response_reconciles_on_later_page_after_restart(self) -> None:
        # Simulate process exit before any exception handler can record the failure.
        with self._interrupted_post(SystemExit), self.assertRaises(SystemExit):
            self.b.poll_completions_once()
        self._restart_bridge()

        def thread_page(channel: str, root_ts: str, limit: int = 25, *, cursor: str | None = None):
            if cursor == "page2":
                return self.b.composio.sent_slack, None
            return [{"ts": root_ts, "text": "Alert"}], "page2"

        with mock.patch.object(self.b.composio, "fetch_slack_thread_page", thread_page):
            self.b.poll_completions_once()
            self.b.poll_completions_once()
        self.assertEqual(self.b.store.get_thread(self.key)["status"], "replied")
        self.assertEqual(len(self.b.composio.sent_slack), 1)

    def test_unconfirmed_post_needs_review_without_resend(self) -> None:
        with self._interrupted_post(TimeoutError):
            self.assertEqual(self.b.poll_completions_once(), 0)
        self.assertEqual(len(self.b.composio.sent_slack), 1)

        self.b.composio.fail_thread_ts.add(self.ts)
        self.b.poll_completions_once()
        self.assertEqual(self.b.store.get_thread(self.key)["status"], "open")

        self.b.composio.fail_thread_ts.clear()
        self._restart_bridge()
        # The five attempts include the send and the failed read before restart.
        for _ in range(2):
            self.b.poll_completions_once()
            self.assertEqual(self.b.store.get_thread(self.key)["status"], "open")
        self.b.poll_completions_once()
        self.assertEqual(self.b.store.get_thread(self.key)["status"], "delivery_failed")
        self.assertEqual(len(self.b.composio.sent_slack), 1)
