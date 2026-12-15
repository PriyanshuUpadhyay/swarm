"""Unconfirmed prompts need manual inspection, not another dispatch."""

import io
import json
import unittest
import urllib.error
from unittest.mock import patch

import bridge
import flow_ctl
import test_bridge


class UnconfirmedStartTests(unittest.TestCase):
    setUp = test_bridge.BridgeSwarmTests.setUp
    tearDown = test_bridge.BridgeSwarmTests.tearDown

    def poll_then_restart(self) -> None:
        self.swarm.starts_state["start-1"]["done"]["sendUnconfirmed"] = True
        self.assertEqual(self.b.poll_completions_once(), 0)
        self.store.close()
        self.store = bridge.Store(self.root / "state.sqlite")
        restarted = bridge.Bridge(
            self.config, self.store, self.swarm, self.composio, self.github, self.secret
        )
        self.assertEqual(restarted.poll_completions_once(), 0)
        self.assertEqual(len(self.swarm.started), 1)
        self.assertEqual(self.swarm.sent_messages, [])

    def assert_session_warning(self, output: list[str]) -> None:
        self.assertTrue(any("sess-1" in line and "unconfirmed" in line.lower() for line in output))

    def test_unconfirmed_lead_batch_is_not_delivered_or_replayed(self) -> None:
        trigger = self.b.process_trigger(
            "SLACK_CHANNEL_MESSAGE_RECEIVED",
            {"channel": "C1", "user": "U2", "team": "T_ACME", "ts": "100.1", "text": "alex check X"},
        )
        with self.assertLogs("flow-composio-bridge", level="WARNING") as notices:
            self.poll_then_restart()
            event = self.store.get_lead_event(trigger["event_key"])
            self.assertEqual(event["status"], "send_unconfirmed")
            self.assertEqual(self.store.get_meta("lead_session_id"), "sess-1")
            self.assertIsNone(self.store.get_meta("lead_start_id"))
        self.assert_session_warning(notices.output)

    def idle_lead_response(self, request, timeout):
        if request.get_method() == "GET":
            snapshot = {
                "sessions": [{"id": "sess-1"}],
                "agents": {"sess-1": [{"id": "orchestrator", "alive": True, "state": "done"}]},
            }
            return io.BytesIO(json.dumps(snapshot).encode())
        self.posts.append(request)
        body = io.BytesIO(b'{"error":"send unconfirmed","sendUnconfirmed":true}')
        raise urllib.error.HTTPError(request.full_url, 409, "Conflict", {}, body)

    def test_existing_lead_does_not_replay_an_unconfirmed_send(self) -> None:
        token = self.root / "ui-token"
        token.write_text("fixture-only", encoding="utf-8")
        self.b.swarm = bridge.SwarmClient("http://invalid.test", str(token))
        self.store.set_meta("lead_session_id", "sess-1")
        self.store.enqueue_lead_event(event_key="event-1", source="slack_mention", item_key="item-1",
                                      title="Check work", payload="Check work", now_unix_secs=100)
        self.posts = []
        with patch("urllib.request.urlopen", side_effect=self.idle_lead_response):
            with self.assertLogs("flow-composio-bridge", level="WARNING") as notices:
                self.assertEqual([self.b.pump_lead_queue_once(t) for t in (101, 102)], [0, 0])
        self.assertEqual(len(self.posts), 1)
        self.assertEqual(self.posts[0].get_header("X-Swarm-Send-Unconfirmed".capitalize()), "1")
        self.assertEqual(self.store.get_lead_event("event-1")["status"], "send_unconfirmed")
        self.assert_session_warning(notices.output)

    def test_unconfirmed_chat_keeps_session_without_forwarding_reply(self) -> None:
        flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="github_pr", item_key="github_pr:42",
            title="Review PR #42", role="chat", prompt_text="Review changes",
        )
        self.swarm.replies["sess-1"] = "## Summary\nUnrelated reply"
        with self.assertLogs("flow-composio-bridge", level="WARNING") as notices:
            self.poll_then_restart()
        self.assert_session_warning(notices.output)
        row = self.store.get_thread("github_pr:42")
        self.assertEqual(row["swarm_session_id"], "sess-1")
        self.assertEqual(row["status"], "send_unconfirmed")
        self.assertEqual(self.composio.sent_slack, [])
