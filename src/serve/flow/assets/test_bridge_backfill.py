"""Slack monitor catch-up while new alerts keep arriving."""

from __future__ import annotations

import unittest

import flow_monitor
import test_bridge_monitor


class MonitorBackfillTests(unittest.TestCase):
    def test_retry_at_a_moving_head_does_not_starve_older_alerts(self) -> None:
        fixture = test_bridge_monitor.BridgeMonitorTests()
        fixture.setUp()
        self.addCleanup(fixture.tearDown)
        bridge = fixture.b
        slack = fixture.composio
        channel = "C0123456789"
        self.assertEqual(bridge.run_monitor_poll_once(), 0)  # Seed an empty channel.

        first = {"ts": "1797200000.000001", "text": "New spike: first"}
        slack.history.append(first)
        slack.threads_by_key[(channel, first["ts"])] = [first]
        slack.history.extend(
            {"ts": f"17972000{i:02d}.000001", "text": "Recovered"} for i in range(1, 100)
        )

        # Each new bot needs a thread read, and only the newest read times out.
        for i in range(3):
            ts = f"179720010{i}.000001"
            slack.history.append({"ts": ts, "bot_id": "B1", "text": "See details"})
            slack.threads_by_key[(channel, ts)] = [{"ts": ts, "text": "New spike: bot"}]
            slack.fail_thread_ts = {ts}
            bridge.run_monitor_poll_once()

        first_key = flow_monitor.monitor_item_key(channel, first["ts"])
        self.assertIsNotNone(bridge.store.get_lead_event(first_key))
        slack.fail_thread_ts.clear()
        bridge.run_monitor_poll_once()
        for msg in slack.history[-3:]:
            key = flow_monitor.monitor_item_key(channel, msg["ts"])
            self.assertIsNotNone(bridge.store.get_lead_event(key))
