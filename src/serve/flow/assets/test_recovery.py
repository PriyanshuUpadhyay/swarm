"""Queue recovery at poll, dispatch and Slack delivery boundaries."""

from unittest.mock import patch
from urllib.error import HTTPError

from test_bridge_fixtures import DispatchCase, make_pr
from test_bridge_monitor import MonitorCase


class MonitorQueueTests(MonitorCase):
    def test_queued_alert_waits_for_the_same_authorized_route(self) -> None:
        channel = "C0123456789"
        ts = "1797200000.000001"
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        spike = {"ts": ts, "text": "New spike: outage"}
        self.composio.history_pages[(channel, None)] = ([spike], None)
        self.composio.threads_by_key[(channel, ts)] = [spike]
        self.config["swarm"]["max_concurrent_chats"] = 1
        self.store.save_thread(item_key="busy", source="linear", swarm_session_id="busy")
        self.assertEqual(self.b.run_monitor_poll_once(), 1)
        self.store.mark_thread_status("busy", "done")

        self.config["slack"]["team_id"] = "T_OTHER"
        self.b.pump_dispatch_queue_once()
        self.assertEqual(self.swarm.started, [])
        self.config["slack"]["team_id"] = "T_ACME"
        self.config["monitor"]["enabled"] = False
        self.b.pump_dispatch_queue_once()
        self.assertEqual(self.swarm.started, [])

        self.config["monitor"]["enabled"] = True
        self.b.pump_dispatch_queue_once()
        self.assertEqual(len(self.swarm.started), 1)


class RecoveryTests(DispatchCase):
    def test_seed_marker_does_not_cross_workspaces(self) -> None:
        self.store.set_meta("github_seeded", "1")
        self.config["github"]["repo"] = "acme/other"
        self.github.prs = [make_pr(1, "existing")]
        self.github.prs[0]["url"] = "https://github.com/acme/other/pull/1"
        self.assertEqual(self.b.run_github_poll_once(1000), 0)
        self.assertEqual(self.b.run_github_poll_once(1100), 0)
        self.assertEqual(self.swarm.started, [])
        self.github.prs[0]["headRefOid"] = "updated"
        self.assertEqual(self.b.run_github_poll_once(1200), 1)

    def test_pause_reconciles_old_heads_without_starting_new_work(self) -> None:
        self.store.set_meta("github_seeded", "1")
        self.github.prs = [make_pr(n, "old") for n in (1, 2, 3)]
        self.b.run_github_poll_once(1000)
        pause = self.root / "paused"
        pause.touch()
        self.github.prs = [make_pr(1, "old", is_draft=True), make_pr(2, "new"), make_pr(3, "old")]
        self.assertEqual(self.b.run_github_poll_once(1100), 0)
        self.assertEqual(self.swarm.started, [])

        pause.unlink()
        self.b.pump_dispatch_queue_once(1110)
        self.assertEqual(len(self.swarm.started), 1)
        self.assertIn("Fix issue #3", self.swarm.started[0]["prompt"])
        self.assertEqual(self.b.run_github_poll_once(1120), 1)

    def test_retry_does_not_revive_a_cancelled_head(self) -> None:
        self.store.set_meta("github_seeded", "1")
        self.github.prs = [make_pr(1, "old")]
        self.b.run_github_poll_once(1000)
        start = self.swarm.begin_chat

        def rejected(**kwargs: object) -> str:
            self.store.cancel_pending_pr("github_pr:1", "github_pr:1:old", None, 1061)
            raise HTTPError("/start", 429, "busy", {}, None)

        self.swarm.begin_chat = rejected
        self.b.pump_dispatch_queue_once(1060)
        self.swarm.begin_chat = start
        self.b.pump_dispatch_queue_once(1100)
        self.assertEqual(self.swarm.started, [])
        self.assertEqual(self.store.event_disposition("github_pr:1:old"), "rule_superseded")
        self.assertEqual(self.b.run_github_poll_once(1110), 1)

    def test_blocked_chair_waits_for_owner(self) -> None:
        self.thread("1")
        chair = self.swarm.snapshot["agents"]["1"][0]
        chair["state"] = "blocked"
        self.mention("2", "1")
        self.assertEqual(self.swarm.sent_messages, [])
        chair["state"] = "working"
        self.b.pump_dispatch_queue_once(1010)
        self.assertEqual(len(self.swarm.sent_messages), 1)

    def test_missing_initial_transcript_is_not_a_rejected_message(self) -> None:
        self.thread("1")
        with patch.object(self.swarm, "last_assistant_text", side_effect=HTTPError("/log", 404, "", {}, None)):
            self.mention("2", "1")
        self.assertEqual(self.swarm.sent_messages, [])
        self.b.pump_dispatch_queue_once(1020)
        self.assertEqual(len(self.swarm.sent_messages), 1)

    def test_permanent_error_after_accepted_resume_keeps_slot(self) -> None:
        self.thread("1", alive=False)
        self.mention("2", "1")
        self.assertEqual(self.swarm.resumed, ["1"])
        with patch.object(self.swarm, "send_message", side_effect=HTTPError("/send", 403, "", {}, None)):
            self.b.pump_dispatch_queue_once(1010)
        self.assertEqual(self.store.count_in_flight_threads(), 1)
        self.assertEqual(self.store.get_dispatch_event("slack_mention:C123:1")["status"], "uncertain")

    def test_relative_retry_after_starts_at_response(self) -> None:
        self.thread("1")
        with self.b.dispatch_lock:
            self.mention("2", "1")
        clock = [1000.0]

        def limited(sid: str, text: str) -> None:
            clock[0] = 1030.5
            raise HTTPError("/send", 429, "", {"Retry-After": "120"}, None)

        with patch("flow_rules.time.time", lambda: clock[0]), patch.object(self.swarm, "send_message", limited):
            self.b.pump_dispatch_queue_once()
        self.b.pump_dispatch_queue_once(1150)
        self.assertEqual(self.swarm.sent_messages, [])
        self.b.pump_dispatch_queue_once(1151)
        self.assertEqual(len(self.swarm.sent_messages), 1)

    def test_read_unavailable_respects_retry_after(self) -> None:
        self.thread("1")
        error = HTTPError("/log", 503, "", {"Retry-After": "120"}, None)
        with patch.object(self.swarm, "last_assistant_text", side_effect=error):
            self.mention("2", "1")
        self.b.pump_dispatch_queue_once(1119)
        self.assertEqual(self.swarm.sent_messages, [])
        self.b.pump_dispatch_queue_once(1120)
        self.assertEqual(len(self.swarm.sent_messages), 1)

    def test_unverified_chat_cannot_send_private_results(self) -> None:
        self.store.save_thread(item_key="old", source="linear", swarm_session_id="old")
        self.swarm.snapshot["agents"]["old"] = [{"id": "orchestrator", "alive": True, "state": "done"}]
        self.swarm.replies["old"] = "private"
        self.b.poll_completions_once(1010)
        self.assertEqual(self.composio.sent_slack, [])

    def test_changed_destination_blocks_waiting_and_completion_notices(self) -> None:
        with self.b.dispatch_lock:
            self.mention("1")
        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        self.b.pump_dispatch_queue_once(1010)
        self.restart()
        self.swarm.replies["sess-1"] = "private"
        for state in ("blocked", "done"):
            self.swarm.snapshot["agents"]["sess-1"][0]["state"] = state
            self.b.poll_completions_once(1020)
            self.assertEqual(self.composio.sent_slack, [])

    def test_followup_from_another_dm_cannot_leak_back_to_original(self) -> None:
        self.thread("1")
        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        self.mention("2", "1")
        self.assertEqual(len(self.swarm.sent_messages), 1)

        self.config["slack"]["draft_dm_channel_id"] = "D_SELF"
        self.swarm.replies["1"] = "private"
        self.b.poll_completions_once(1020)
        self.assertEqual(self.composio.sent_slack, [])

    def test_changed_project_blocks_completion_to_same_dm(self) -> None:
        self.mention("1")
        self.config["github"]["repo"] = "other/project"
        self.swarm.snapshot["agents"]["sess-1"][0]["state"] = "done"
        self.swarm.replies["sess-1"] = "private"
        self.b.poll_completions_once(1020)
        self.assertEqual(self.composio.sent_slack, [])
