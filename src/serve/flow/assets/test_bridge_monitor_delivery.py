"""Public Slack RCA delivery across incomplete writes and private follow-ups."""

from __future__ import annotations

import json
from unittest import mock

import bridge
import flow_monitor
import test_bridge_monitor


class MonitorDeliveryTests(test_bridge_monitor.MonitorCase):
    def setUp(self) -> None:
        super().setUp()
        self.channel = "C0123456789"
        self.ts = "1797213618.104159"
        self.key = self.start_alert(self.channel, self.ts)
        self.url = self.store.get_thread(self.key)["source_url"]

    def _spawn(self, key: str, url: str, source: str = "slack_monitor") -> None:
        # Reproduce a historical replacement without claiming a second intake for the same event.
        start = self.swarm.begin_chat(cwd=self.b.project_cwd(), role="chat", prompt="Run RCA")
        self.swarm.snapshot["agents"][f"sess-{len(self.swarm.started)}"][0]["state"] = "done"
        self.store.save_thread(
            source=source, item_key=key, swarm_start_id=start, status="starting",
            source_url=url or None, delivery_scope=self.b.delivery_scope(),
        )

    def test_monitor_needs_recorded_alert_and_its_own_permalink(self) -> None:
        other = flow_monitor.monitor_item_key(self.b, self.channel, "1797213618.104160")
        other_url = f"https://acme.slack.com/archives/{self.channel}/p1797213618104160"
        self._spawn(other, other_url)  # A valid thread that did not trigger intake.
        self._spawn(self.key, other_url)  # A real alert paired with the wrong URL.
        for session in ("sess-2", "sess-3"):
            self.b.swarm.replies[session] = "ACTION: RCA_ONLY\n## Thread Reply\nPrivate findings."

        self.b.poll_completions_once()
        self.assertEqual([post["channel"] for post in self.b.composio.sent_slack], ["D_SELF", "D_SELF"])

    def test_replacement_cannot_reuse_alert_source_or_permalink(self) -> None:
        self._spawn(self.key, "", "slack_mention")
        self.b.swarm.replies["sess-2"] = "ACTION: RCA_ONLY\n## Thread Reply\nPrivate notes."
        self.b.poll_completions_once()
        row = self.b.store.get_thread(self.key)
        self.assertEqual((row["source"], row["source_url"]), ("slack_mention", None))
        self.assertEqual([post["channel"] for post in self.b.composio.sent_slack], ["D_SELF"])

    def test_replacement_retains_link_only_for_same_non_monitor_source(self) -> None:
        url = "https://github.com/acme/demo/pull/42"
        for source, link, expected in (
            ("slack_monitor", "", None),
            ("slack_mention", url, url),
            ("slack_mention", "", url),
            ("linear", "", None),
        ):
            with self.subTest(source=source, link=link):
                self._spawn(self.key, link, source)
                self.assertEqual(self.b.store.get_thread(self.key)["source_url"], expected)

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

    def test_legacy_unverified_monitor_cannot_send_public_or_private(self) -> None:
        self.store.save_thread(
            source="slack_monitor", item_key=self.key, swarm_session_id="sess-1", source_url=self.url,
        )
        self.swarm.replies["sess-1"] = "ACTION: RCA_ONLY\n## Thread Reply\nPrivate findings."
        self.b.poll_completions_once()
        self.assertEqual(self.composio.sent_slack, [])

    def test_public_channel_cannot_serve_as_self_dm(self) -> None:
        self.config["slack"]["draft_dm_channel_id"] = self.channel
        self.store.save_thread(
            source="slack_monitor", item_key=self.key, swarm_session_id="sess-1",
            source_url=self.url, delivery_scope=self.b.delivery_scope(),
        )
        self.swarm.replies["sess-1"] = "ACTION: NEEDS_INPUT\nPrivate draft"
        self.b.poll_completions_once()
        self.assertEqual(self.composio.sent_slack, [])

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

    def _reopen(self, private: bool = True) -> None:
        # Historical follow-up turns can still own pending writes. New alerts get their own chat.
        store = self.b.store
        event = "followup:1"
        if private:
            store.set_meta(flow_monitor.monitor_private_meta_key(self.key), "1")
        store.upsert_dispatch_event(
            event_key=event, item_key=self.key, source="slack_mention" if private else "slack_monitor",
            payload_json="{}", title="Follow-up", debounce_max_secs=0,
        )
        self.assertTrue(store.claim_dispatch_event(event, slot_limit=0, resume_item_key=self.key, resuming=False))
        store.reopen_for_followup(self.key, event_key=event, delivery_scope=self.b.delivery_scope())

    def _check_private_delivery(self) -> None:
        self.swarm.replies["sess-1"] = "ACTION: RCA_ONLY\n## Thread Reply\nPrivate notes."
        self.b.poll_completions_once()
        self.assertEqual([post["channel"] for post in self.composio.sent_slack], ["D_SELF"])
        self.assertEqual(self.store.get_thread(self.key)["swarm_session_id"], "sess-1")
        self.assertFalse(self.store.list_starting_threads())

    def test_private_alert_before_start_poll(self) -> None:
        self.store.set_meta(flow_monitor.monitor_private_meta_key(self.key), "1")
        self._check_private_delivery()

    def test_private_session_while_watcher_attaches(self) -> None:
        poll = self.swarm.poll_start

        def mark_private(start_id: str):
            self.store.set_meta(flow_monitor.monitor_private_meta_key("sess-1"), "1")
            return poll(start_id)

        with mock.patch.object(self.swarm, "poll_start", mark_private):
            self._check_private_delivery()

    def test_private_followup_response_lost_after_attachment(self) -> None:
        self.b.poll_completions_once()
        self.store.set_meta(flow_monitor.monitor_private_meta_key("sess-1"), "1")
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
        self._reopen(private=False)
        self.b.swarm.replies["sess-1"] += "\n## Verification\nNew private notes."
        self._restart_bridge()

        self.b.poll_completions_once()
        self.assertEqual(len(self.b.composio.sent_slack), 1)
        self.assertEqual(self.b.store.get_thread(self.key)["status"], "open")
        self.b.composio.threads_by_key[(self.channel, self.ts)] = self.b.composio.sent_slack
        self.b.poll_completions_once()
        self.assertEqual(self.b.store.get_thread(self.key)["status"], "open")
        self.assertEqual(len(self.b.composio.sent_slack), 1)
        self.b.poll_completions_once()  # A Verification-only change is not a new public reply.
        self.assertEqual(len(self.b.composio.sent_slack), 1)

    def test_old_confirmation_cannot_close_same_second_public_followup(self) -> None:
        now = self.b.store.get_thread(self.key)["created_unix_secs"]
        with mock.patch("time.time", return_value=now):
            with self._interrupted_post(TimeoutError):
                self.b.poll_completions_once()
            self._reopen(private=False)
        self.b.swarm.replies["sess-1"] = "ACTION: RCA_ONLY\n## Thread Reply\nSecond shard healthy."
        self._restart_bridge()
        self.b.composio.threads_by_key[(self.channel, self.ts)] = list(self.b.composio.sent_slack)
        self.b.poll_completions_once()
        self.b.poll_completions_once()
        posts = self.b.composio.sent_slack
        self.assertEqual([post["channel"] for post in posts], [self.channel, self.channel])
        self.assertIn("Second shard healthy.", posts[1]["text"])

    def test_confirming_old_post_keeps_new_private_answer_eligible(self) -> None:
        with self._interrupted_post(TimeoutError):
            self.b.poll_completions_once()
        self._reopen()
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

    def test_old_failure_cannot_close_a_followup_during_readback(self) -> None:
        with self._interrupted_post(TimeoutError):
            self.b.poll_completions_once()
        for _ in range(3):
            self.b.poll_completions_once()

        def reopen_during_last_read(*args, **kwargs):
            self._reopen()
            return [], None

        with mock.patch.object(self.b.composio, "fetch_slack_thread_page", reopen_during_last_read):
            self.b.poll_completions_once()
        self._restart_bridge()
        self.b.swarm.replies["sess-1"] = "ACTION: NEEDS_INPUT\nPrivate question."
        self.b.poll_completions_once()
        posts = self.b.composio.sent_slack
        self.assertEqual([post["channel"] for post in posts], [self.channel, "D_SELF"])
        self.assertIn("Private question.", posts[1]["text"])

    def test_replacement_after_lost_post_can_deliver_new_private_reply(self) -> None:
        with self._interrupted_post(TimeoutError):
            self.b.poll_completions_once()
        self._spawn(self.key, "")
        self._restart_bridge()
        self.b.swarm.replies["sess-2"] = "ACTION: NEEDS_INPUT\nReplacement question."
        for _ in range(2):
            self.b.poll_completions_once()
        posts = self.b.composio.sent_slack
        self.assertEqual([post["channel"] for post in posts], [self.channel, "D_SELF"])
        self.assertIn("Replacement question.", posts[1]["text"])

    def test_pre_session_reservation_blocks_only_the_uncertain_reply(self) -> None:
        with self._interrupted_post(TimeoutError):
            self.b.poll_completions_once()
        key = f"monitor_post:{self.key}"
        digest = json.loads(self.b.store.get_meta(key))["digest"]
        self.b.store.set_meta(key, json.dumps({"attempts": 1, "digest": digest, "draft_pr_url": None}))
        self._restart_bridge()
        self.b.config["monitor"]["enabled"] = False
        self.b.poll_completions_once()
        self.assertEqual(len(self.b.composio.sent_slack), 1)
        self._reopen()
        self.b.swarm.replies["sess-1"] = "ACTION: NEEDS_INPUT\nNew question."
        self.b.poll_completions_once()
        self.assertEqual([post["channel"] for post in self.b.composio.sent_slack], [self.channel, "D_SELF"])

    def test_bad_attempt_count_cannot_interrupt_other_deliveries(self) -> None:
        with self._interrupted_post(TimeoutError):
            self.b.poll_completions_once()
        key = f"monitor_post:{self.key}"
        post = json.loads(self.b.store.get_meta(key))
        post["attempts"] = "unknown"
        self.b.store.set_meta(key, json.dumps(post))
        self._spawn(flow_monitor.monitor_item_key(self.b, self.channel, "1797213618.104160"), "")
        self.b.swarm.replies["sess-2"] = "ACTION: NEEDS_INPUT\nUnrelated question."
        self._restart_bridge()
        self.b.poll_completions_once()
        self.assertEqual(self.b.store.get_thread(self.key)["status"], "delivery_failed")
        self.assertIn("Unrelated question.", self.b.composio.sent_slack[1]["text"])

    def test_missing_digest_cannot_release_uncertain_reply_to_private_dm(self) -> None:
        with self._interrupted_post(TimeoutError):
            self.b.poll_completions_once()
        key = f"monitor_post:{self.key}"
        post = json.loads(self.b.store.get_meta(key))
        del post["digest"]
        self.b.store.set_meta(key, json.dumps(post))
        self.store.set_meta(flow_monitor.monitor_private_meta_key(self.key), "1")
        self._restart_bridge()
        self.b.poll_completions_once()
        self.b.poll_completions_once()
        self.assertEqual(len(self.b.composio.sent_slack), 1)
        self.assertEqual(self.b.store.get_thread(self.key)["status"], "delivery_failed")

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

        self._reopen()
        self._restart_bridge()
        self.b.poll_completions_once()  # The chair still shows the uncertain reply.
        self.assertEqual(len(self.b.composio.sent_slack), 1)
        self.b.swarm.replies["sess-1"] = "ACTION: NEEDS_INPUT\nNew private question."
        self.b.poll_completions_once()
        self.assertEqual([post["channel"] for post in self.b.composio.sent_slack], [self.channel, "D_SELF"])
