#!/usr/bin/env python3
"""Regression tests for Lead recovery, pause queue hold, legacy SQLite upgrade, and byte budgets."""

from __future__ import annotations

import json
import pathlib
import sqlite3
import unittest

import bridge
import flow_ctl
import flow_lead
from test_bridge import BridgeSwarmTests


class BridgeLeadHardeningTests(BridgeSwarmTests):
    def test_lead_start_failure_requeues_pause_holds_queue_and_no_dm_marks_done(self) -> None:
        # 1. Start frame with sendError rejects bad-lead, requeues trigger, and retries cleanly.
        res = self.b.process_trigger(
            "SLACK_CHANNEL_MESSAGE_RECEIVED",
            {"channel": "C1", "user": "U2", "team": "T_ACME", "ts": "100.1", "text": "alex check X"},
        )
        self.assertEqual(res["status"], "sent_to_lead")
        self.swarm.starts_state["start-1"] = {
            "done": {"state": "completed", "session": "bad-lead", "sendError": "chair dead"}
        }

        self.b.poll_completions_once(now_unix_secs=1700000100)
        self.assertIsNone(self.store.get_meta("lead_session_id"))
        self.assertEqual(len(self.swarm.started), 2)

        self.b.poll_completions_once(now_unix_secs=1700000110)
        self.assertEqual(self.store.get_meta("lead_session_id"), "sess-2")

        # 2. Pause holds queued triggers before reaching the Lead chat.
        self.swarm.snapshot["agents"]["sess-2"] = [{"id": "orchestrator", "alive": True, "state": "working"}]
        self.b.process_trigger(
            "SLACK_CHANNEL_MESSAGE_RECEIVED",
            {"channel": "C1", "user": "U2", "team": "T_ACME", "ts": "100.2", "text": "alex check Y"},
        )
        self.swarm.snapshot["agents"]["sess-2"] = [{"id": "orchestrator", "alive": True, "state": "done"}]
        pathlib.Path(self.config["pause_file"]).write_text("paused\n", encoding="utf-8")

        self.b.poll_completions_once(now_unix_secs=1700000120)
        self.assertEqual(len(self.swarm.sent_messages), 0)
        self.assertEqual(len(self.store.list_pending_lead_events()), 1)

        # 3. GitHub-only (no Slack DM) marks finished chats 'done' and never labels reviewed PR as Draft PR.
        pathlib.Path(self.config["pause_file"]).unlink()
        self.config["slack"]["draft_dm_channel_id"] = ""
        flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="github_pr",
            item_key="github_pr:99", title="Review PR #99", role="chat", prompt_text="Review",
            source_url="https://github.com/acme/demo/pull/99",
        )
        self.b.poll_completions_once(now_unix_secs=1700000200)
        row = self.store.get_thread("github_pr:99")
        sid = row["swarm_session_id"]
        self.swarm.replies[sid] = "## Summary\nReviewed https://github.com/acme/demo/pull/99."

        self.assertEqual(self.b.poll_completions_once(now_unix_secs=1700000210), 1)
        done_row = self.store.get_thread("github_pr:99")
        self.assertEqual(done_row["status"], "done")
        self.assertIsNone(done_row["draft_pr_url"])
        self.assertEqual(len(self.composio.sent_slack), 0)

    def test_legacy_sqlite_upgrade_and_cjk_batch_byte_budget(self) -> None:
        legacy_db = self.root / "legacy.sqlite"
        conn = sqlite3.connect(str(legacy_db))
        conn.execute(
            "CREATE TABLE threads (item_key TEXT PRIMARY KEY, source TEXT NOT NULL, "
            "status TEXT NOT NULL, created_unix_secs INTEGER NOT NULL)"
        )
        conn.commit()
        conn.close()

        upgraded = bridge.Store(legacy_db)
        try:
            upgraded.save_thread(
                item_key="k1", source="github_pr", swarm_session_id="s1",
                status="open", last_delivered_hash="abc123",
            )
            self.assertEqual(upgraded.get_thread("k1")["last_delivered_hash"], "abc123")
        finally:
            upgraded.close()

        cjk_events = [
            {"id": i, "source": "slack_mention", "item_key": f"k:{i}", "payload": "\u4e2d" * 12000}
            for i in range(1, 4)
        ]
        selected, batch = flow_lead._select_batch(self.b, cjk_events)
        self.assertEqual(len(selected), 1)
        self.assertLess(len(json.dumps({"text": batch}, ensure_ascii=False).encode("utf-8")), 60000)


if __name__ == "__main__":
    unittest.main()
