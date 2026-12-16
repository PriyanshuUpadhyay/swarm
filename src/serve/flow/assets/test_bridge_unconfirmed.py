"""Unconfirmed prompts need manual inspection, not another dispatch."""

import io
import json
import urllib.error
from unittest.mock import patch

from flow_clients import SwarmClient
from test_bridge_fixtures import DispatchCase


class UnconfirmedStartTests(DispatchCase):
    def test_unconfirmed_chat_keeps_session_without_forwarding_reply(self) -> None:
        self.mention("1")
        self.swarm.starts_state["start-1"]["done"]["sendUnconfirmed"] = True
        self.swarm.replies["sess-1"] = "## Summary\nUnrelated reply"
        self.swarm.snapshot["agents"]["sess-1"][0]["state"] = "done"
        with self.assertLogs("flow-composio-bridge", level="WARNING") as notices:
            self.assertEqual(self.b.poll_completions_once(), 0)
        self.assertTrue(any("sess-1" in line and "unconfirmed" in line.lower() for line in notices.output))

        self.restart()
        self.assertEqual(self.b.poll_completions_once(), 0)
        row = self.store.get_thread("slack_mention:C123:1")
        self.assertEqual(row["swarm_session_id"], "sess-1")
        self.assertEqual(row["status"], "send_unconfirmed")
        self.assertEqual(self.store.count_in_flight_threads(), 1)
        self.assertEqual(self.composio.sent_slack, [])
        self.assertEqual(len(self.swarm.started), 1)
        self.assertEqual(self.swarm.sent_messages, [])

    def test_unconfirmed_followup_is_held_without_replay(self) -> None:
        token = self.root / "ui-token"
        token.write_text("fixture-only", encoding="utf-8")
        self.thread("1")
        self.b.swarm = SwarmClient("http://invalid.test", str(token))
        posts = []

        def respond(request, timeout):
            if request.get_method() == "GET":
                data = self.swarm.snapshot if request.full_url.endswith("/snapshot") else {"rows": []}
                return io.BytesIO(json.dumps(data).encode())
            posts.append(request)
            body = io.BytesIO(b'{"error":"send unconfirmed","sendUnconfirmed":true}')
            raise urllib.error.HTTPError(request.full_url, 409, "Conflict", {}, body)

        with patch("urllib.request.urlopen", side_effect=respond):
            self.mention("2", "1")
            self.b.pump_dispatch_queue_once(1100)
        self.assertEqual(len(posts), 1)
        self.assertEqual(posts[0].get_header("X-Swarm-Send-Unconfirmed".capitalize()), "1")
        self.assertTrue(json.loads(posts[0].data)["flow_followup"])
        self.assertEqual(self.store.get_dispatch_event("slack_mention:C123:1")["status"], "uncertain")
