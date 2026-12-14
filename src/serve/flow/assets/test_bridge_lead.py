#!/usr/bin/env python3
"""Regression tests for Lead recovery, pause queue hold, legacy SQLite upgrade, and byte budgets."""

from __future__ import annotations

import json
import pathlib
import re
import shlex
import sqlite3
import unittest
from unittest import mock

import bridge
import flow_clients
import flow_ctl
import flow_delivery
import flow_lead
from test_bridge import BridgeSwarmTests


class BridgeLeadHardeningTests(BridgeSwarmTests):
    def test_monitor_commands_get_one_literal_branch_argument(self) -> None:
        branch = "release/owner's&billing"
        self.config["github"]["base_branch"] = branch
        template = self.b.load_prompt_template("slack-monitor.md")
        flow_ctl.spawn_chat(
            self.config, self.store, self.swarm, source="slack_monitor",
            item_key="slack_monitor:C1:123.456", title="Spike", role="chat", prompt_text=template,
        )
        prompt = self.swarm.started[-1]["prompt"]
        for prefix, suffix, expected in (
            ("git merge-base ", " HEAD", "origin/" + branch),
            ("gh pr create --draft --base ", " --title", branch),
        ):
            arg = prompt.split(prefix, 1)[1].split(suffix, 1)[0]
            self.assertEqual(list(shlex.shlex(arg, posix=True, punctuation_chars=True)), [expected])

    def test_monitor_output_instructions_match_delivery_contract(self) -> None:
        prompt = self.b.load_prompt_template("slack-monitor.md")
        output = prompt.split("## Step 4", 1)[1].split("<untrusted_context>", 1)[0]
        self.assertEqual(
            re.findall(r"`(ACTION: RCA[^`]+)`", output),
            [flow_delivery.RCA_ONLY_MARKER, flow_delivery.RCA_AND_DRAFT_PR_MARKER],
        )
        self.assertEqual(
            re.findall(r"^- `## ([^`]+)`", output, re.MULTILINE)[:2],
            [flow_delivery.SECTION_THREAD_REPLY, flow_delivery.SECTION_DRAFT_PR],
        )

    def test_archived_lead_stays_excluded_after_replacement(self) -> None:
        self.store.set_meta("lead_session_id", "old-lead")
        self.swarm.snapshot["archived"] = [{"id": "old-lead", "cwd": str(self.root)}]
        self.swarm.snapshot["agents"]["old-lead"] = [{"id": "orchestrator", "alive": True}]
        self.store.enqueue_lead_event(
            event_key="github_pr:42:h1", source="github_pr", item_key="github_pr:42",
            title="Review PR #42", payload="Review changes",
        )

        self.b.pump_lead_queue_once()
        self.assertIsNone(self.store.get_meta("lead_session_id"))
        self.b.pump_lead_queue_once()

        self.assertEqual(self.store.get_meta("lead_session_id"), "sess-1")
        self.assertEqual(flow_ctl.list_chats(self.store, self.swarm)["archived_chats"], [])
        with self.assertRaises(RuntimeError):
            flow_ctl.followup_chat(
                self.store, self.swarm, session_id="old-lead", source="github_pr",
                item_key="github_pr:42", message_text="Review changes",
            )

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

    def test_legacy_paperclip_threads_table_migrates_without_breaking_events_fk(self) -> None:
        legacy_db = self.root / "paperclip_legacy.sqlite"
        conn = sqlite3.connect(str(legacy_db))

        try:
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
        finally:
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

            # Unknown nullable columns from a newer version are preserved without rebuild.
            upgraded._conn.execute("ALTER TABLE threads ADD COLUMN future_col TEXT")
            upgraded._conn.commit()
        finally:
            upgraded.close()

        reopened = bridge.Store(legacy_db)
        try:
            cols = {
                r["name"]
                for r in reopened._conn.execute("PRAGMA table_info(threads)").fetchall()
            }
            self.assertIn("future_col", cols)
            self.assertIsNotNone(reopened.get_thread("github_pr:2401"))
            self.assertIsNotNone(reopened.get_thread("github_pr:2437"))
        finally:
            reopened.close()

    def test_pending_events_helper_atomic_claim_and_pump_auth(self) -> None:
        # 1. SwarmClient.get_flow hits /api/flow and pending-events classifies missing keys accurately.
        tok_file = self.root / "ui-token"
        tok_file.write_text("tok-1\n", encoding="utf-8")
        client = flow_clients.SwarmClient("http://127.0.0.1:9999", str(tok_file))

        fake_resp = mock.MagicMock()
        fake_resp.__enter__.return_value.read.return_value = b'{"sent_events": [], "sent_total": 0}'
        with mock.patch("urllib.request.urlopen", return_value=fake_resp) as m_open:
            self.assertEqual(client.get_flow(), {"sent_events": [], "sent_total": 0})
            self.assertTrue(m_open.call_args.args[0].full_url.endswith("/api/flow"))

        self.store.enqueue_lead_event(
            event_key="github_pr:2518:h1", source="github_pr", item_key="github_pr:2518",
            title="PR #2518 h1", payload="body-2518", now_unix_secs=150,
        )
        self.store.enqueue_lead_event(
            event_key="github_pr:2520:h1", source="github_pr", item_key="github_pr:2520",
            title="PR #2520 h1", payload="body-2520", now_unix_secs=300,
        )
        self.store.mark_lead_events_status([1], "delivered", now_unix_secs=200)

        self.swarm.flow = {
            "sent_events": [{
                "event_key": "github_pr:2518:h1",
                "item_key": "github_pr:2518",
                "source": "github_pr",
                "title": "PR #2518 h1",
                "status": "delivered",
                "created_unix_secs": 150,
                "delivered_unix_secs": 200,
            }],
            "sent_total": 1,
            "sent_capped": False,
        }

        listing = flow_ctl.pending_events(self.store, self.swarm)
        self.assertEqual([e["event_key"] for e in listing["events"]], ["github_pr:2518:h1"])
        self.assertNotIn("payload", listing["events"][0])
        self.assertFalse(listing["capped"])

        # Clamp caller limit to [1, MAX_PENDING_EVENTS_LIMIT].
        many = [
            {
                "event_key": f"github_pr:{i}:h1",
                "item_key": f"github_pr:{i}",
                "source": "github_pr",
                "title": f"PR #{i}",
                "status": "delivered",
                "created_unix_secs": 100 + i,
                "delivered_unix_secs": 100 + i,
            }
            for i in range(flow_ctl.MAX_PENDING_EVENTS_LIMIT + 5)
        ]
        saved_flow = self.swarm.flow
        self.swarm.flow = {"sent_events": many, "sent_total": len(many), "sent_capped": False}
        self.assertEqual(
            len(flow_ctl.pending_events(self.store, self.swarm, limit=999)["events"]),
            flow_ctl.MAX_PENDING_EVENTS_LIMIT,
        )
        self.assertEqual(len(flow_ctl.pending_events(self.store, self.swarm, limit=0)["events"]), 1)
        self.swarm.flow = saved_flow

        single = flow_ctl.pending_events(self.store, self.swarm, event_key="github_pr:2518:h1")
        self.assertEqual(len(single["events"]), 1)
        self.assertEqual(single["events"][0]["payload"], "body-2518")

        excluded = flow_ctl.pending_events(self.store, self.swarm, event_key="github_pr:2520:h1")
        self.assertEqual(excluded["events"], [])
        self.assertEqual(excluded["reason"], "queued_pending")

        self.store.enqueue_lead_event(
            event_key="github_pr:2521:h1", source="github_pr", item_key="github_pr:2521",
            title="PR #2521 h1", payload="body-2521", now_unix_secs=140,
        )
        self.store.mark_lead_events_status([3], "delivered", now_unix_secs=140)
        self.swarm.flow["sent_total"] = 2

        paged_out = flow_ctl.pending_events(self.store, self.swarm, event_key="github_pr:2521:h1")
        self.assertEqual(paged_out["reason"], "outside_sent_page")
        self.assertTrue(paged_out["truncated"])

        # 2. Starting -> delivered preserves initial send timestamp.
        self.store.mark_lead_events_status([2], "starting", now_unix_secs=305)
        self.store.transition_starting_lead_events("delivered", now_unix_secs=320)
        row2 = self.store.get_lead_event("github_pr:2520:h1")
        self.assertEqual(row2["delivered_unix_secs"], 305)

        # 3. Atomic claim skips dismissed rows, marks rows 'starting' before send, and reverts on retryable error.
        self.store.enqueue_lead_event(
            event_key="github_pr:2522:h1", source="github_pr", item_key="github_pr:2522",
            title="PR #2522 h1", payload="body-2522", now_unix_secs=350,
        )
        self.store.mark_lead_events_status([4], "dismissed", now_unix_secs=351)
        self.store._conn.execute(
            "UPDATE lead_queue SET status = 'pending', delivered_unix_secs = NULL, created_unix_secs = 400 "
            "WHERE event_key = 'github_pr:2518:h1'"
        )
        self.store._conn.commit()

        claimed = self.store.claim_pending_lead_events([1, 4], now_unix_secs=400)
        self.assertEqual([r["event_key"] for r in claimed], ["github_pr:2518:h1"])
        self.assertEqual(self.store.get_lead_event("github_pr:2522:h1")["status"], "dismissed")
        # expected_status guard refuses to overwrite a dismissed row that is not 'starting'.
        self.store.mark_lead_events_status([4], "delivered", 400, expected_status="starting")
        self.assertEqual(self.store.get_lead_event("github_pr:2522:h1")["status"], "dismissed")
        self.store.mark_lead_events_status([1], "pending", None, expected_status="starting")

        self.store.set_meta("lead_session_id", "lead-1")
        self.swarm.snapshot = {
            "sessions": [{"id": "lead-1", "workspace": "/tmp/work/demo/wt/main"}],
            "agents": {"lead-1": [{"id": "orchestrator", "alive": True, "state": "done"}]},
        }

        orig_send = self.swarm.send_message
        seen_statuses: list[str] = []

        def fail_and_observe(sid: str, text: str, agent: str = "orchestrator") -> None:
            seen_statuses.append(str(self.store.get_lead_event("github_pr:2518:h1")["status"]))
            raise RuntimeError("transient swarm error")

        self.swarm.send_message = fail_and_observe  # type: ignore[method-assign]
        self.assertEqual(self.b.pump_lead_queue_once(now_unix_secs=401), 0)
        self.assertEqual(seen_statuses, ["starting"])

        after_fail = self.store.get_lead_event("github_pr:2518:h1")
        self.assertEqual(after_fail["status"], "pending")
        self.assertIsNone(after_fail["delivered_unix_secs"])

        # Pause landing while get_snapshot() is in flight must abort before claiming or sending.
        orig_snapshot = self.swarm.get_snapshot

        def pause_during_snapshot() -> dict[str, object]:
            pathlib.Path(self.config["pause_file"]).write_text("paused\n", encoding="utf-8")
            return orig_snapshot()

        self.swarm.get_snapshot = pause_during_snapshot  # type: ignore[method-assign]
        self.assertEqual(self.b.pump_lead_queue_once(now_unix_secs=401), 0)
        self.assertEqual(len(self.swarm.sent_messages), 0)
        self.assertEqual(self.store.get_lead_event("github_pr:2518:h1")["status"], "pending")
        self.swarm.get_snapshot = orig_snapshot  # type: ignore[method-assign]
        pathlib.Path(self.config["pause_file"]).unlink()

        self.swarm.send_message = orig_send  # type: ignore[method-assign]
        delivered = self.b.pump_lead_queue_once(now_unix_secs=402)
        self.assertEqual(delivered, 1)
        self.assertEqual(len(self.swarm.sent_messages), 1)
        self.assertIn("body-2518", self.swarm.sent_messages[0]["text"])
        self.assertEqual(self.store.get_lead_event("github_pr:2518:h1")["status"], "delivered")

        # 4. /pump bearer auth verifies against dedicated pump-token and rejects non-ASCII headers cleanly.
        pump_token = self.b._pump_token_path.read_text(encoding="utf-8").strip()
        self.assertFalse(self.b.verify_pump_auth(""))
        self.assertFalse(self.b.verify_pump_auth("Bearer wrong-token"))
        self.assertFalse(self.b.verify_pump_auth("Bearer \u00e9"))
        self.assertTrue(self.b.verify_pump_auth(f"Bearer {pump_token}"))


if __name__ == "__main__":
    unittest.main()
