"""Cross-source routing through the Flow bridge."""

from __future__ import annotations

import sqlite3

import bridge
from test_bridge_fixtures import BridgeTestCase, make_pr


class SlackLinkTests(BridgeTestCase):
    def mention(self, ts: int, text: str, root: int | None = None) -> None:
        data = {"channel": "C1", "user": "U1", "ts": str(ts), "text": f"alex {text}"}
        if root is not None:
            data["thread_ts"] = str(root)
        result = self.b.process_trigger("SLACK_CHANNEL_MESSAGE_RECEIVED", data, now_unix_secs=ts)
        self.assertEqual(result["status"], "dispatched")

    def open_pr(self) -> None:
        self.store.set_meta("github_seeded", "1")
        self.github.prs = [make_pr(2443, "aaaa11111111")]
        self.b.run_github_poll_once(now_unix_secs=1000)
        self.b.pump_dispatch_queue_once(now_unix_secs=1060)
        self.b.poll_completions_once(now_unix_secs=1061)

    def test_only_exact_github_pr_urls_link_slack_to_the_review(self) -> None:
        self.open_pr()
        self.mention(
            1100,
            "https://notgithub.com/acme/demo/pull/2443 "
            "https://example.org/github.com/acme/demo/pull/2443 "
            "https://github.com/acme/other/pull/2443 "
            "https://github.com/acme/demo/pull/2443extra "
            "https://github.com/acme/demo/pull/2443/files",
        )
        self.assertEqual(self.swarm.sent_messages, [])
        self.assertEqual(len(self.swarm.started), 2)

        self.mention(1200, "<https://github.com/Acme/Demo/pull/2443|review>")
        self.assertEqual([m["session"] for m in self.swarm.sent_messages], ["sess-1"])

    def test_workspace_switch_never_reuses_a_pr_or_linked_chat(self) -> None:
        self.open_pr()
        self.mention(1100, "see PR #2443")
        self.config["github"]["repo"] = "another/project"
        self.mention(1200, "see PR #2443", root=1100)
        self.assertEqual(len(self.swarm.sent_messages), 1)
        self.assertEqual(len(self.swarm.started), 2)

    def test_poll_does_not_relabel_a_response_after_workspace_switch(self) -> None:
        self.store.set_meta("github_seeded", "1")

        def switched(**kwargs: bool) -> list[dict]:
            self.config["swarm"]["project_cwd"] = "/new/checkout"
            return [make_pr(2443, "aaaa11111111")]

        self.github.list_my_prs = switched
        self.assertEqual(self.b.run_github_poll_once(now_unix_secs=1000), 0)
        self.assertIsNone(self.store.get_dispatch_event("github_pr:2443"))
        self.b.pump_dispatch_queue_once(now_unix_secs=1100)
        self.assertEqual(self.swarm.started, [])

    def test_linear_fetch_cannot_cross_a_workspace_change_or_advance_watermark(self) -> None:
        before = "2026-01-01T00:00:00Z"
        self.store.set_meta("linear_last_poll_iso", before)

        def switched(*args: str) -> tuple[list[dict], bool]:
            self.config["github"]["repo"] = "another/project"
            return [{"id": "lin-1", "teamId": "team-eng", "labelIds": ["lbl-ready"]}], False

        self.composio.fetch_linear_labeled_issues = switched
        self.assertEqual(self.b.run_linear_poll_once(now_unix_secs=1000), 0)
        self.assertEqual(self.store.get_meta("linear_last_poll_iso"), before)
        self.assertEqual(self.swarm.started, [])

    def test_first_boot_never_assigns_unknown_history_to_the_new_checkout(self) -> None:
        self.open_pr()
        self.store._conn.execute("DELETE FROM meta")
        self.store._conn.commit()
        self.config["github"]["repo"] = "another/project"

        for ts in (1100, 1200):
            self.b = bridge.Bridge(self.config, self.store, self.swarm, self.composio, self.github, self.secret)
            self.mention(ts, "look at PR #2443")
        self.assertEqual(self.swarm.sent_messages, [])
        self.assertEqual(len(self.swarm.started), 3)

    def test_link_priority_finds_an_old_live_chat_and_reports_omitted_context(self) -> None:
        for i in range(40):
            self.store.save_thread(
                item_key=f"slack_mention:C1:100:{i}", source="slack_mention", status="replied",
                chat_title=f"archive {i}", swarm_session_id=f"sid-{i}", now_unix_secs=100 + i,
                delivery_scope=self.b.delivery_scope(),
            )
        self.swarm.snapshot["sessions"].append({"id": "sid-0"})
        self.swarm.snapshot["agents"]["sid-0"] = [{"id": "orchestrator", "alive": True}]
        self.mention(200, "continue", root=100)
        self.assertEqual(self.swarm.sent_messages[0]["session"], "sid-0")

        self.swarm.snapshot["sessions"].clear()
        self.mention(300, "archived", root=100)
        prompt = self.swarm.started[0]["prompt"]
        self.assertIn("Additional related chats omitted", prompt)
        self.assertEqual(prompt.count("archive "), 5)

    def test_channel_history_is_prompt_context_not_a_link(self) -> None:
        self.open_pr()
        self.composio.thread_messages = [{"ts": "1080", "text": "Earlier review of PR #2443"}]
        self.mention(1100, "fix a typo")
        self.assertEqual(self.swarm.sent_messages, [])
        self.assertIn("Earlier review of PR #2443", self.swarm.started[1]["prompt"])

    def test_thread_keeps_its_pr_link_without_history_after_restart(self) -> None:
        self.open_pr()
        self.composio.thread_messages = [{"ts": "1080", "text": "Review PR #2443"}]
        self.mention(1100, "please look", root=1080)
        self.composio.thread_messages.clear()
        self.store.close()
        self.store = bridge.Store(self.root / "state.sqlite")
        self.b = bridge.Bridge(self.config, self.store, self.swarm, self.composio, self.github, self.secret)
        self.mention(1200, "one more thing", root=1080)
        self.assertEqual([m["session"] for m in self.swarm.sent_messages], ["sess-1", "sess-1"])
        self.assertEqual(self.store.count_in_flight_threads(), 1)

    def test_exact_linear_ticket_links_but_its_numeric_prefix_does_not(self) -> None:
        self.b.process_trigger(
            "LINEAR_ISSUE_UPDATED",
            {
                "id": "lin-1", "identifier": "ENG-200", "teamId": "team-eng", "labelIds": ["lbl-ready"],
                "title": "Fix timeout", "url": "https://linear.app/acme/issue/ENG-200/fix-timeout",
            },
            now_unix_secs=1000,
        )
        self.b.poll_completions_once(now_unix_secs=1010)
        self.mention(1100, "check ENG-20")
        self.mention(1200, "check ENG-200")
        self.mention(1300, "also check the logs", root=1200)
        self.assertEqual(len(self.swarm.started), 2)
        self.assertEqual([m["session"] for m in self.swarm.sent_messages], ["sess-1", "sess-1"])
        self.assertIn("check ENG-200", self.swarm.sent_messages[0]["text"])

    def test_upgrade_keeps_event_references_when_retiring_required_paperclip_columns(self) -> None:
        path = self.root / "paperclip.sqlite"
        db = sqlite3.connect(path)
        db.executescript("""
            CREATE TABLE threads(item_key TEXT PRIMARY KEY, source TEXT, status TEXT,
                                 created_unix_secs INTEGER, paperclip_issue_id TEXT NOT NULL);
            CREATE TABLE events(event_key TEXT PRIMARY KEY, item_key TEXT REFERENCES threads(item_key),
                                source TEXT, received_unix_secs INTEGER, disposition TEXT);
            INSERT INTO threads VALUES ('github_pr:1', 'github_pr', 'replied', 100, 'old');
            INSERT INTO events VALUES ('old', 'github_pr:1', 'github_pr', 100, 'review_chat_starting');
        """)
        db.close()

        self.store.close()
        self.store = bridge.Store(path)
        self.store.save_thread(item_key="github_pr:2", source="github_pr", status="starting")
        self.assertEqual(self.store.get_thread("github_pr:1")["status"], "replied")
        self.assertEqual(self.store.get_thread("github_pr:2")["status"], "starting")
        self.assertTrue(self.store.has_event("old"))
        self.store._conn.execute("ALTER TABLE threads ADD COLUMN future_col TEXT")
        self.store.close()

        self.store = bridge.Store(path)
        self.assertIn("future_col", self.store.get_thread("github_pr:1"))
        self.assertTrue(self.store.has_event("old"))

    def test_upgrade_preserves_legacy_slack_keys_and_linear_issue_urls(self) -> None:
        path = self.root / "legacy.sqlite"
        db = sqlite3.connect(path)
        db.executescript("""
            CREATE TABLE threads(item_key TEXT PRIMARY KEY, source TEXT, status TEXT,
                                 created_unix_secs INTEGER, swarm_session_id TEXT, source_url TEXT);
            CREATE TABLE events(event_key TEXT PRIMARY KEY, item_key TEXT REFERENCES threads(item_key),
                                source TEXT, received_unix_secs INTEGER, disposition TEXT);
            INSERT INTO threads VALUES
                ('slack_mention:C1:100:105', 'slack_mention', 'open', 105, 'slack', NULL),
                ('linear:lin-2', 'linear', 'open', 106, 'linear', 'https://linear.app/acme/issue/ENG-2/bug');
            INSERT INTO events VALUES ('lead_followup:slack_mention:C1:90:92:linear@123',
                'linear:lin-2', 'slack_mention', 110, 'lead_followup');
        """)
        db.close()

        self.store.close()
        verified = self.b.original_workspace
        self.store = bridge.Store(path)
        self.store.set_meta("verified_workspace", verified)
        self.b = bridge.Bridge(self.config, self.store, self.swarm, self.composio, self.github, self.secret)
        for sid in ("slack", "linear"):
            self.swarm.snapshot["sessions"].append({"id": sid})
            self.swarm.snapshot["agents"][sid] = [{"id": "orchestrator", "alive": True, "state": "working"}]

        self.mention(200, "please follow up", root=100)
        self.mention(300, "check ENG-2")
        self.mention(400, "continue", root=90)
        self.assertEqual([m["session"] for m in self.swarm.sent_messages], ["slack", "linear", "linear"])
        self.assertEqual(self.swarm.started, [])
