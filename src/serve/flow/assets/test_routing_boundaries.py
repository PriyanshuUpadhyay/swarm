"""Recheck routing after slow reads and before sending any work."""

import json
from unittest.mock import patch
from urllib.error import HTTPError

from test_bridge_fixtures import DispatchCase, make_pr, saved_session
from test_bridge_monitor import MonitorCase


class ContextTests(DispatchCase):
    def setUp(self) -> None:
        super().setUp()
        self.store.set_meta("github_seeded", "1")
        self.store.save_thread(
            item_key="github_pr:7", source="github_pr", status="replied",
            swarm_session_id="old", github_head_oid="previous", delivery_scope=self.b.delivery_scope(),
        )
        self.swarm.replies["old"] = "confidential prior review"
        self.github.prs = [make_pr(7, "next")]

    def test_queued_scope_cannot_borrow_a_different_destinations_history(self) -> None:
        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        self.b.run_github_poll_once(1000)
        self.config["slack"]["draft_dm_channel_id"] = "D_SELF"
        self.b.pump_dispatch_queue_once(1060)
        self.assertNotIn("confidential prior review", self.swarm.started[0]["prompt"])

    def test_queued_scope_cannot_reopen_a_different_destinations_archive(self) -> None:
        self.swarm.snapshot["archived"] = [{
            "id": "old", "cwd": str(self.root), "chair_provider": "pi", "chair_id": "saved",
        }]

        def resume(sid: str, *, flow_archived: bool) -> None:
            self.swarm.resumed.append(sid)

        self.swarm.resume_chat = resume
        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        self.b.run_github_poll_once(1000)
        self.config["slack"]["draft_dm_channel_id"] = "D_SELF"
        self.b.pump_dispatch_queue_once(1060)
        self.assertEqual(self.swarm.resumed, [])
        self.assertNotIn("confidential prior review", self.swarm.started[0]["prompt"])

    def test_unresumable_stopped_session_supplies_context_to_a_new_chat(self) -> None:
        cases = (
            {"chair_provider": "codex", "chair_id": None},
            {"chair_id": " "},
            {"chair_provider": "unknown"},
            {"adapter": "retired"},
        )
        self.config["swarm"]["max_concurrent_chats"] = len(cases)

        for n, invalid in enumerate(cases, start=1):
            with self.subTest(invalid=invalid):
                sid = str(n)
                self.thread(sid, alive=False)
                self.swarm.snapshot["sessions"][-1].update(invalid)
                self.swarm.replies[sid] = f"previous reply for {sid}"
                self.mention(str(n + 10), sid)
                self.assertNotIn(sid, self.swarm.resumed)
                self.assertIn(self.swarm.replies[sid], self.swarm.started[-1]["prompt"])

    def test_stopped_session_cannot_resume_for_another_destination(self) -> None:
        self.swarm.snapshot["sessions"] = [saved_session("old", self.root)]
        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        self.b.run_github_poll_once(1000)
        self.b.pump_dispatch_queue_once(1060)
        self.assertEqual(self.swarm.resumed, [])
        self.assertNotIn("confidential prior review", self.swarm.started[0]["prompt"])

    def test_accepted_resume_requires_confirmation_if_destination_changes(self) -> None:
        self.thread("1", alive=False)
        self.mention("2", "1")
        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        self.b.pump_dispatch_queue_once(1070)
        self.assertEqual(self.swarm.sent_messages, [])
        self.assertEqual(self.store.get_dispatch_event("slack_mention:C123:1")["status"], "uncertain")

    def test_revoked_accepted_resume_stays_reserved(self) -> None:
        self.thread("1", alive=False)
        self.mention("2", "1")
        self.assertEqual(self.swarm.resumed, ["1"])
        self.store.revoke_delivery("slack_mention:C123:1")
        self.b.pump_dispatch_queue_once(1070)
        self.assertEqual(self.swarm.sent_messages, [])
        self.assertEqual(self.store.get_dispatch_event("slack_mention:C123:1")["status"], "uncertain")
        self.assertEqual(self.store.count_in_flight_threads(), 1)

    def test_rejected_live_send_cannot_resume_a_revoked_chat_on_retry(self) -> None:
        self.thread("1")
        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        with patch.object(self.swarm, "send_message", side_effect=ConnectionRefusedError("offline")) as send:
            event = self.mention("2", "1")
            send.assert_called_once()

        self.config["slack"]["draft_dm_channel_id"] = "D_SELF"
        self.swarm.snapshot["agents"]["1"][0]["alive"] = False
        self.b.pump_dispatch_queue_once(1070)
        self.assertEqual(self.swarm.resumed, [])
        self.assertEqual(self.swarm.started, [])
        self.assertEqual(self.store.event_disposition(event["event_key"]), "dispatch_failed")

    def test_resume_retry_requires_original_destination(self) -> None:
        self.swarm.snapshot["archived"] = [{
            "id": "old", "cwd": str(self.root), "chair_provider": "pi", "chair_id": "saved",
        }]

        def offline(sid: str, *, flow_archived: bool) -> None:
            self.swarm.resumed.append(sid)
            raise ConnectionRefusedError("offline")

        self.swarm.resume_chat = offline
        self.b.run_github_poll_once(1000)
        self.b.pump_dispatch_queue_once(1060)
        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        self.b.pump_dispatch_queue_once(1070)
        self.assertEqual(self.swarm.resumed, ["old"])
        self.config["slack"]["draft_dm_channel_id"] = "D_SELF"
        self.b.pump_dispatch_queue_once(1080)
        self.assertEqual(self.swarm.resumed, ["old", "old"])

    def test_route_change_during_prior_read_discards_prepared_prompt(self) -> None:
        def switch(sid: str) -> str:
            self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
            return self.swarm.replies[sid]

        self.swarm.last_assistant_text = switch
        self.b.run_github_poll_once(1000)
        self.b.pump_dispatch_queue_once(1060)
        self.b.pump_dispatch_queue_once(1070)
        self.assertEqual(len(self.swarm.started), 1)
        self.assertNotIn("confidential prior review", self.swarm.started[0]["prompt"])

    def test_stopped_chat_with_deleted_checkout_supplies_context_instead_of_resuming(self) -> None:
        self.swarm.snapshot["sessions"] = [saved_session("old", self.root / "removed")]
        self.config["swarm"]["max_concurrent_chats"] = 1
        self.thread("1")
        self.b.run_github_poll_once(1000)
        with patch.object(self.swarm, "last_assistant_text", wraps=self.swarm.last_assistant_text) as read:
            self.b.pump_dispatch_queue_once(1060)
            read.assert_not_called()
        self.assertEqual(self.swarm.started, [])

        self.store.mark_thread_status("slack_mention:C123:1", "done")
        self.b.pump_dispatch_queue_once(1070)
        self.assertEqual(self.swarm.resumed, [])
        self.assertIn("confidential prior review", self.swarm.started[0]["prompt"])

    def test_draft_during_prior_result_read_cancels_spawn(self) -> None:
        def cancel(sid: str) -> str:
            self.store.cancel_pending_pr("github_pr:7", "github_pr:7:next", None, 1061)
            return self.swarm.replies[sid]

        self.swarm.last_assistant_text = cancel
        self.b.run_github_poll_once(1000)
        self.b.pump_dispatch_queue_once(1060)
        self.assertEqual(self.swarm.started, [])
        self.assertEqual(self.store.event_disposition("github_pr:7:next"), "rule_superseded")

    def test_workspace_reload_during_claim_blocks_resume(self) -> None:
        self.thread("1", alive=False)
        path = self.root / "config.json"
        path.write_text(json.dumps(self.config), encoding="utf-8")
        self.b.config_path = path

        def change_repo() -> None:
            cfg = {**self.config, "github": {**self.config["github"], "repo": "acme/other"}}
            path.write_text(json.dumps(cfg), encoding="utf-8")

        with self.store.write_tx() as db:
            db.create_function("change_repo", 0, change_repo)
            db.execute(
                "CREATE TEMP TRIGGER switch_repo AFTER UPDATE ON dispatch_queue "
                "WHEN NEW.status = 'resuming' BEGIN SELECT change_repo(); END"
            )
        self.mention("2", "1")
        self.assertEqual(self.swarm.resumed, [])

    def test_workspace_reload_during_transcript_read_blocks_followup(self) -> None:
        self.thread("1")
        path = self.root / "config.json"
        self.b.config_path = path

        def change_workspace(sid: str) -> str:
            cfg = {**self.config, "swarm": {**self.config["swarm"], "project_cwd": "/another/project"}}
            path.write_text(json.dumps(cfg), encoding="utf-8")
            return "previous reply"

        self.swarm.last_assistant_text = change_workspace
        self.mention("2", "1")
        self.assertEqual(self.swarm.sent_messages, [])


class UnconfirmedSendTests(DispatchCase):
    def test_conflict_after_typing_keeps_the_followup_on_hold(self) -> None:
        self.thread("1")
        send = self.swarm.send_message

        def lost_ack(sid: str, text: str) -> None:
            send(sid, text)
            raise HTTPError("/api/chat/send", 409, "CLI failed", {}, None)

        self.swarm.send_message = lost_ack
        self.mention("2", "1")
        self.b.pump_dispatch_queue_once(1100)
        self.assertEqual(len(self.swarm.sent_messages), 1)
        row = self.store.get_dispatch_event("slack_mention:C123:1")
        self.assertIsNotNone(row)
        self.assertEqual(row["status"], "uncertain")

    def _dismiss_lost_send(self) -> None:
        self.thread("1")
        send = self.swarm.send_message

        def lost_ack(sid: str, text: str) -> None:
            send(sid, text)
            raise TimeoutError("response lost")

        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        self.swarm.send_message = lost_ack
        event = self.mention("2", "1")
        self.assertEqual(len(self.swarm.sent_messages), 1)
        self.config["slack"]["draft_dm_channel_id"] = "D_SELF"

        # Confirmed dismissal cascades to the reservation.
        with self.store.write_tx() as db:
            deleted = db.execute(
                "DELETE FROM dispatch_queue WHERE event_key = ? AND status = 'uncertain'",
                (event["event_key"],),
            )
            self.assertEqual(deleted.rowcount, 1)

        self.swarm.replies["1"] = "private response for the second destination"
        self.b.poll_completions_once(1100)
        self.assertEqual(self.composio.sent_slack, [])

    def test_stopped_chat_cannot_resume_after_dismissal(self) -> None:
        self._dismiss_lost_send()
        self.swarm.snapshot["agents"]["1"][0]["alive"] = False
        self.mention("3", "1", now=1110)
        self.assertEqual(self.swarm.resumed, [])
        prompt = self.swarm.started[0]["prompt"]
        self.assertNotIn(self.swarm.replies["1"], prompt)
        self.assertNotIn("slack_mention:C123:1", prompt)

    def test_dismissed_lost_send_cannot_reenable_the_previous_dm(self) -> None:
        self._dismiss_lost_send()
        # Archiving the chat must not restore permission to reuse its history.
        self.swarm.snapshot["sessions"] = []
        self.swarm.snapshot["archived"] = [{
            "id": "1", "cwd": str(self.root), "chair_provider": "pi", "chair_id": "saved",
        }]
        with patch.object(self.swarm, "resume_chat") as resume:
            self.mention("3", "1", now=1110)
            resume.assert_not_called()
        self.assertNotIn(self.swarm.replies["1"], self.swarm.started[0]["prompt"])


class MonitorPermissionTests(MonitorCase):
    def test_disabling_monitor_during_template_load_stops_launch(self) -> None:
        channel = "C0123456789"
        ts = "1797200000.000001"
        self.assertEqual(self.b.run_monitor_poll_once(), 0)
        spike = {"ts": ts, "text": "New spike: outage"}
        self.composio.history_pages[(channel, None)] = ([spike], None)
        self.composio.threads_by_key[(channel, ts)] = [spike]
        load = self.b.load_prompt_template
        path = self.root / "config.json"
        path.write_text(json.dumps(self.config), encoding="utf-8")
        self.b.config_path = path

        def disable(name: str) -> str:
            cfg = {**self.config, "monitor": {**self.config["monitor"], "enabled": False}}
            path.write_text(json.dumps(cfg), encoding="utf-8")
            return load(name)

        self.b.load_prompt_template = disable
        self.assertEqual(self.b.run_monitor_poll_once(), 1)
        self.assertEqual(self.swarm.started, [])
