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

    def test_lead_queue_transitions_update_events_disposition(self) -> None:
        res1 = self.b.process_trigger(
            "SLACK_CHANNEL_MESSAGE_RECEIVED",
            {"channel": "C1", "user": "U2", "team": "T_ACME", "ts": "200.1", "text": "alex first"},
        )
        ev1 = res1["event_key"]
        row1 = self.store._conn.execute(
            "SELECT disposition FROM events WHERE event_key = ?", (ev1,)
        ).fetchone()
        self.assertEqual(row1["disposition"], "starting_lead")

        # Complete lead start -> disposition moves to sent_to_lead.
        self.b.poll_completions_once(now_unix_secs=1700000100)
        row1 = self.store._conn.execute(
            "SELECT disposition FROM events WHERE event_key = ?", (ev1,)
        ).fetchone()
        self.assertEqual(row1["disposition"], "sent_to_lead")

        # Busy lead -> stays queued_for_lead until delivered.
        self.swarm.snapshot["agents"]["sess-1"] = [{"id": "orchestrator", "alive": True, "state": "working"}]
        res2 = self.b.process_trigger(
            "SLACK_CHANNEL_MESSAGE_RECEIVED",
            {"channel": "C1", "user": "U2", "team": "T_ACME", "ts": "200.2", "text": "alex second"},
        )
        ev2 = res2["event_key"]
        row2 = self.store._conn.execute(
            "SELECT disposition FROM events WHERE event_key = ?", (ev2,)
        ).fetchone()
        self.assertEqual(row2["disposition"], "queued_for_lead")

        self.swarm.snapshot["agents"]["sess-1"] = [{"id": "orchestrator", "alive": True, "state": "done"}]
        self.b.poll_completions_once(now_unix_secs=1700000150)
        row2 = self.store._conn.execute(
            "SELECT disposition FROM events WHERE event_key = ?", (ev2,)
        ).fetchone()
        self.assertEqual(row2["disposition"], "sent_to_lead")

    def test_legacy_paperclip_threads_table_migrates_without_breaking_events_fk(self) -> None:
        legacy_db = self.root / "paperclip_legacy.sqlite"
        conn = sqlite3.connect(str(legacy_db))
        conn.executescript(
            """
            CREATE TABLE threads (
                item_key TEXT PRIMARY KEY,
                source TEXT NOT NULL,
                paperclip_issue_id TEXT NOT NULL,
                paperclip_identifier TEXT,
                slack_channel TEXT,
                slack_thread_ts TEXT,
                linear_issue_id TEXT,
                linear_identifier TEXT,
                status TEXT NOT NULL,
                created_unix_secs INTEGER NOT NULL,
                replied_unix_secs INTEGER,
                source_url TEXT,
                github_pr_number INTEGER,
                github_head_oid TEXT,
                draft_pr_url TEXT,
                swarm_start_id TEXT,
                swarm_session_id TEXT,
                swarm_workspace TEXT,
                swarm_role TEXT,
                chat_title TEXT,
                waiting_notified INTEGER NOT NULL DEFAULT 0,
                last_delivered_hash TEXT
            );
            CREATE TABLE events (
                event_key TEXT PRIMARY KEY,
                item_key TEXT REFERENCES threads(item_key),
                source TEXT NOT NULL,
                received_unix_secs INTEGER NOT NULL,
                disposition TEXT NOT NULL
            );
            INSERT INTO threads (
                item_key, source, paperclip_issue_id, status, created_unix_secs,
                swarm_session_id, chat_title
            ) VALUES (
                'github_pr:2401', 'github_pr', 'pc-1', 'replied', 1700000000,
                'sess-2401', 'Review PR #2401'
            );
            INSERT INTO events VALUES (
                'github_pr:2401:abc', 'github_pr:2401', 'github_pr', 1700000000, 'review_chat_starting'
            );
            """
        )
        conn.close()

        upgraded = bridge.Store(legacy_db)
        try:
            # Previously crashed with: NOT NULL constraint failed: threads.paperclip_issue_id
            upgraded.save_thread(
                item_key="github_pr:2437",
                source="github_pr",
                swarm_start_id="start-2437",
                swarm_role="chat",
                chat_title="Review PR #2437",
                status="starting",
                source_url="https://github.com/acme/demo/pull/2437",
                github_pr_number=2437,
                github_head_oid="d3046f06dae5",
            )
            upgraded.record_event(
                "lead_spawn:github_pr:2437:start-2437",
                "github_pr",
                "lead_spawned",
                item_key="github_pr:2437",
            )

            existing = upgraded.get_thread("github_pr:2401")
            self.assertIsNotNone(existing)
            self.assertEqual(existing["swarm_session_id"], "sess-2401")
            self.assertEqual(existing["chat_title"], "Review PR #2401")

            created = upgraded.get_thread("github_pr:2437")
            self.assertIsNotNone(created)
            self.assertEqual(created["status"], "starting")

            cols = {
                r["name"]
                for r in upgraded._conn.execute("PRAGMA table_info(threads)").fetchall()
            }
            self.assertNotIn("paperclip_issue_id", cols)

            fk_rows = upgraded._conn.execute("PRAGMA foreign_key_list(events)").fetchall()
            self.assertEqual([r["table"] for r in fk_rows], ["threads"])
            self.assertEqual(upgraded._conn.execute("PRAGMA foreign_key_check").fetchall(), [])
        finally:
            upgraded.close()

        # Re-opening is idempotent and preserves all rows.
        reopened = bridge.Store(legacy_db)
        try:
            self.assertIsNotNone(reopened.get_thread("github_pr:2401"))
            self.assertIsNotNone(reopened.get_thread("github_pr:2437"))
        finally:
            reopened.close()


if __name__ == "__main__":
    unittest.main()
