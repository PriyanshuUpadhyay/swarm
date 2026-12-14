"""Public Slack RCA delivery across incomplete writes and private follow-ups."""

from __future__ import annotations

import json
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
        self.url = fixture.record_alert(self.channel, self.ts)
        self._spawn(self.key, self.url)

    def _spawn(self, key: str, url: str) -> None:
        flow_ctl.spawn_chat(
            self.b.config, self.b.store, self.b.swarm, source="slack_monitor",
            item_key=key, title="Monitor outage", role="chat", prompt_text="Run RCA", source_url=url,
        )

    def test_monitor_needs_recorded_alert_and_its_own_permalink(self) -> None:
        other = flow_monitor.monitor_item_key(self.channel, "1797213618.104160")
        other_url = f"https://acme.slack.com/archives/{self.channel}/p1797213618104160"
        self._spawn(other, other_url)  # A valid thread that did not trigger intake.
        self._spawn(self.key, other_url)  # A real alert paired with the wrong URL.
        for session in ("sess-2", "sess-3"):
            self.b.swarm.replies[session] = "ACTION: RCA_ONLY\n## Thread Reply\nPrivate findings."

        self.b.poll_completions_once()
        self.assertEqual([post["channel"] for post in self.b.composio.sent_slack], ["D_SELF", "D_SELF"])

    def test_replacement_cannot_reuse_alert_source_or_permalink(self) -> None:
        flow_ctl.spawn_chat(
            self.b.config, self.b.store, self.b.swarm, source="slack_mention",
            item_key=self.key, title="Private chat", role="chat", prompt_text="Check logs",
        )
        self.b.swarm.replies["sess-2"] = "ACTION: RCA_ONLY\n## Thread Reply\nPrivate notes."
        self.b.poll_completions_once()
        row = self.b.store.get_thread(self.key)
        self.assertEqual((row["source"], row["source_url"]), ("slack_mention", None))
        self.assertEqual([post["channel"] for post in self.b.composio.sent_slack], ["D_SELF"])

    def test_late_start_cannot_attach_to_a_replacement(self) -> None:
        self._spawn(self.key, "")
        self.b.swarm.replies["sess-2"] = "ACTION: RCA_ONLY\n## Thread Reply\nPrivate notes."
        poll = self.b.swarm.poll_start

        def replace_during_poll(start_id: str):
            self._spawn(self.key, self.url)
            return poll(start_id)

        with mock.patch.object(self.b.swarm, "poll_start", replace_during_poll):
            self.b.poll_completions_once()
        self.assertEqual(self.b.composio.sent_slack, [])
        self.b.poll_completions_once()
        self.assertEqual(self.b.store.get_thread(self.key)["swarm_session_id"], "sess-3")

    def test_late_start_failure_cannot_cancel_a_replacement(self) -> None:
        def replace_during_poll(start_id: str):
            self._spawn(self.key, self.url)
            return {"done": {"state": "failed"}}

        with mock.patch.object(self.b.swarm, "poll_start", replace_during_poll):
            self.b.poll_completions_once()
        self.b.poll_completions_once()
        self.assertEqual(self.b.store.get_thread(self.key)["swarm_session_id"], "sess-2")

    def test_verification_code_sample_cannot_authorize_public_reply(self) -> None:
        self.b.swarm.replies["sess-1"] = (
            "ACTION: RCA_ONLY\n## Verification\n```text\n## Thread Reply\nPRIVATE_LOG\n```"
        )
        self.assertEqual(self.b.poll_completions_once(), 1)
        self.assertEqual(self.b.composio.sent_slack[0]["channel"], "D_SELF")

    def test_permissions_changed_while_reading_reply(self) -> None:
        config = self.b.store.db_path.parent / "config.json"
        self.b.config_path = config
        config.write_text(json.dumps(self.b.config), encoding="utf-8")

        def read_reply(session: str) -> str:
            updated = {**self.b.config, "monitor": {**self.b.config["monitor"], "reply_in_thread": False}}
            config.write_text(json.dumps(updated), encoding="utf-8")
            return "ACTION: RCA_ONLY\n## Thread Reply\nPrivate findings."

        with mock.patch.object(self.b.swarm, "last_assistant_text", read_reply):
            self.assertEqual(self.b.poll_completions_once(), 1)
        self.assertEqual(self.b.composio.sent_slack[0]["channel"], "D_SELF")

    def test_lead_cannot_notify_a_public_channel_as_self_dm(self) -> None:
        self.b.config["slack"]["draft_dm_channel_id"] = self.channel
        with self.assertRaises(RuntimeError):
            flow_ctl.notify_dm(self.b.config, self.b.composio, self.b.store, "Private draft")
        self.assertEqual(self.b.composio.sent_slack, [])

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
        self.assertEqual([post["channel"] for post in self.b.composio.sent_slack], ["D_SELF"])
        rows = self.b.store.list_recent_threads()
        self.assertEqual(sum(row["swarm_session_id"] == "sess-1" for row in rows), 1)
        self.assertFalse(self.b.store.list_starting_threads())

    def test_private_followup_before_start_poll(self) -> None:
        self._private_followup()
        self._check_private_delivery()

    def test_private_followup_while_watcher_attaches_session(self) -> None:
        send = self.b.swarm.send_message

        def send_and_attach(session: str, message: str) -> None:
            send(session, message)
            self.b.poll_completions_once()

        with mock.patch.object(self.b.swarm, "send_message", send_and_attach):
            self._private_followup()
        self.assertEqual([row["item_key"] for row in self.b.store.list_recent_threads()], [self.key])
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

    def test_uncertain_post_survives_same_alert_followup(self) -> None:
        with self._interrupted_post(TimeoutError):
            self.b.poll_completions_once()
        flow_ctl.followup_chat(
            self.b.store, self.b.swarm, session_id="sess-1", source="slack_monitor",
            item_key=self.key, message_text="Check another query",
        )
        self.b.swarm.replies["sess-1"] += "\n## Verification\nNew private notes."
        self._restart_bridge()

        self.b.poll_completions_once()
        self.assertEqual(len(self.b.composio.sent_slack), 1)
        self.assertEqual(self.b.store.get_thread(self.key)["status"], "open")
        self.b.composio.threads_by_key[(self.channel, self.ts)] = self.b.composio.sent_slack
        self.b.poll_completions_once()
        self.assertEqual(self.b.store.get_thread(self.key)["status"], "replied")
        self.assertEqual(len(self.b.composio.sent_slack), 1)

    def test_confirming_old_post_keeps_new_private_answer_eligible(self) -> None:
        with self._interrupted_post(TimeoutError):
            self.b.poll_completions_once()
        self._private_followup()
        self._restart_bridge()
        self.b.composio.threads_by_key[(self.channel, self.ts)] = list(self.b.composio.sent_slack)
        self.b.poll_completions_once()
        self.assertEqual(len(self.b.composio.sent_slack), 1)
        self.b.swarm.replies["sess-1"] = "ACTION: NEEDS_INPUT\nPrivate question."
        self.b.poll_completions_once()
        self.b.poll_completions_once()
        posts = self.b.composio.sent_slack
        self.assertEqual([post["channel"] for post in posts], [self.channel, "D_SELF"])
        self.assertIn("Private question.", posts[1]["text"])

    def test_uncertain_post_cannot_switch_to_dm(self) -> None:
        with self._interrupted_post(TimeoutError):
            self.b.poll_completions_once()
        self.b.config["monitor"]["enabled"] = False
        self.b.poll_completions_once()
        self.assertEqual(self.b.store.get_thread(self.key)["status"], "delivery_failed")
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
