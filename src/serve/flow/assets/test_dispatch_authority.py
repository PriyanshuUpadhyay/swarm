"""Dispatch verifies authority and capacity before committing a claim."""

from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
from typing import Callable
from unittest.mock import patch
from urllib.error import HTTPError

from test_bridge_fixtures import DispatchCase, make_pr


class DispatchAuthorityTests(DispatchCase):
    def test_competing_intake_defers_the_pump_and_preserves_resume_order(self) -> None:
        self.thread("1", alive=False)
        first = self.mention("2", "1")
        self.assertEqual(self.swarm.resumed, ["1"])
        during_intake = []

        def fetch_channel(_channel: str) -> str:
            # Slack enrichment keeps intake in progress until the competing pump returns.
            pump = pool.submit(self.b.pump_dispatch_queue_once, 1010)
            during_intake.append(pump.result(timeout=1))
            self.assertEqual(self.store.event_disposition(first["event_key"]), "queued")
            self.assertEqual(self.store.count_in_flight_threads(), 1)
            self.assertEqual(self.swarm.sent_messages, [])
            return "#eng"

        with ThreadPoolExecutor(max_workers=1) as pool:
            self.composio.fetch_slack_channel_name = fetch_channel
            self.mention("3", "1", now=1011)

        self.assertEqual(during_intake, [0])
        self.assertEqual(self.swarm.resumed, ["1"])
        self.assertEqual(len(self.swarm.sent_messages), 2)
        self.assertIn("note 2", self.swarm.sent_messages[0]["text"])
        self.assertIn("note 3", self.swarm.sent_messages[1]["text"])

    def test_pause_or_checkout_change_during_revocation_preserves_original_dm(self) -> None:
        self.thread("1")
        original = self.b.delivery_scope()
        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        path = self.root / "config.json"
        path.write_text(json.dumps(self.config), encoding="utf-8")
        self.b.config_path = path
        pause = self.root / "paused"

        def switch_checkout() -> None:
            swarm = {**self.config["swarm"], "project_cwd": "/another/checkout"}
            path.write_text(json.dumps({**self.config, "swarm": swarm}), encoding="utf-8")

        with self.store.write_tx() as db:
            db.create_function("change_route", 0, pause.touch)
            db.execute(
                "CREATE TEMP TRIGGER change_route AFTER UPDATE OF delivery_scope ON threads "
                "WHEN NEW.delivery_scope IS NULL BEGIN SELECT change_route(); END"
            )
        event = self.mention("2", "1")
        self.assertTrue(pause.exists())
        self.assertEqual(self.swarm.sent_messages, [])
        pause.unlink()

        with self.store.write_tx() as db:
            db.create_function("change_route", 0, switch_checkout)
        self.b.pump_dispatch_queue_once(1010)
        self.assertIn("/another/checkout", path.read_text(encoding="utf-8"))
        self.assertEqual(self.swarm.sent_messages, [])
        self.assertEqual(self.store.event_disposition(event["event_key"]), "queued")
        self.assertEqual([row["delivery_scope"] for row in self.store.list_active_threads()], [original])

    def assert_followup_deferred(self, change_settings: Callable[[Path], None]) -> None:
        self.thread("1")
        path = self.root / "config.json"
        path.write_text(json.dumps(self.config), encoding="utf-8")
        self.b.config_path = path

        def read_transcript(_sid: str) -> str:
            change_settings(path)
            return "previous reply"

        with patch.object(self.swarm, "last_assistant_text", read_transcript):
            self.mention("2", "1")
        self.assertEqual(self.swarm.sent_messages, [])

        path.write_text(json.dumps(self.config), encoding="utf-8")
        self.b.pump_dispatch_queue_once(1010)
        self.assertEqual([msg["session"] for msg in self.swarm.sent_messages], ["1"])

    def test_destination_change_with_unchanged_mtime_defers_followup(self) -> None:
        def change_destination(path: Path) -> None:
            # A settings restore can preserve the original modification time.
            saved = path.stat()
            slack = {**self.config["slack"], "draft_dm_channel_id": "D_OTHER"}
            path.write_text(json.dumps({**self.config, "slack": slack}), encoding="utf-8")
            os.utime(path, ns=(saved.st_atime_ns, saved.st_mtime_ns))

        self.assert_followup_deferred(change_destination)

    def test_missing_settings_defer_followup_until_restored(self) -> None:
        self.assert_followup_deferred(Path.unlink)

    def test_rejected_transcript_read_preserves_original_dm_delivery(self) -> None:
        self.thread("1")
        self.swarm.replies["1"] = "answer for the original destination"
        self.config["slack"]["draft_dm_channel_id"] = "D_OTHER"
        denied = HTTPError("/log", 403, "Forbidden", {}, None)
        with patch.object(self.swarm, "last_assistant_text", side_effect=denied):
            event = self.mention("2", "1")
        self.assertEqual(event["status"], "dispatch_failed")
        self.assertEqual(self.swarm.sent_messages, [])

        self.config["slack"]["draft_dm_channel_id"] = "D_SELF"
        self.b.poll_completions_once(1010)
        self.assertEqual([msg["channel"] for msg in self.composio.sent_slack], ["D_SELF"])
        self.assertIn("answer for the original destination", self.composio.sent_slack[0]["text"])

    def test_missing_settings_do_not_revoke_original_dm_for_unsent_work(self) -> None:
        self.thread("1")
        self.swarm.replies["1"] = "answer to the first DM"
        path = self.root / "config.json"
        slack = {**self.config["slack"], "draft_dm_channel_id": "D_OTHER"}
        path.write_text(json.dumps({**self.config, "slack": slack}), encoding="utf-8")
        self.b.config_path = path

        def missing(_sid: str) -> str:
            path.unlink()
            return "answer to the first DM"

        with patch.object(self.swarm, "last_assistant_text", missing):
            event = self.mention("2", "1")
        self.assertEqual(self.swarm.sent_messages, [])
        self.assertFalse(path.exists())
        with self.store.write_tx() as db:
            deleted = db.execute(
                "DELETE FROM dispatch_queue WHERE event_key = ? AND status = 'queued'", (event["event_key"],)
            )
            self.assertEqual(deleted.rowcount, 1)
            db.execute("UPDATE events SET disposition = 'dismissed' WHERE event_key = ?", (event["event_key"],))

        path.write_text(json.dumps(self.config), encoding="utf-8")
        self.b.poll_completions_once(1010)
        self.assertEqual([msg["channel"] for msg in self.composio.sent_slack], ["D_SELF"])


class DispatchCapacityTests(DispatchCase):
    def save_limit(self, limit: int) -> None:
        path = self.root / "config.json"
        swarm = {**self.config["swarm"], "max_concurrent_chats": limit}
        path.write_text(json.dumps({**self.config, "swarm": swarm}), encoding="utf-8")
        # Restoring a saved config can leave the reload cache's timestamp unchanged.
        os.utime(path, (1000, 1000))
        self.b.config_path = path

    def test_snapshot_reload_uses_new_limit_and_zero_removes_it(self) -> None:
        self.thread("1")
        self.store.set_meta("github_seeded", "1")
        self.github.prs = [make_pr(n, "next") for n in (2, 3)]
        self.b.run_github_poll_once(900)

        limits = iter((1, -1, 0))

        def snapshot() -> dict:
            self.save_limit(next(limits))
            return self.swarm.snapshot

        with patch.object(self.swarm, "get_snapshot", snapshot):
            self.b.pump_dispatch_queue_once(1000)
            self.assertEqual(self.swarm.started, [])
            # An invalid limit must not turn into unlimited capacity.
            self.b.pump_dispatch_queue_once(1005)
            self.assertEqual(self.swarm.started, [])
            self.assertEqual(self.b.pump_dispatch_queue_once(1010), 2)

    def test_prior_read_finishes_before_claiming_against_the_new_limit(self) -> None:
        self.thread("1")
        self.store.save_thread(
            item_key="slack_mention:C123:2", source="slack_mention", status="replied",
            swarm_session_id="old", delivery_scope=self.b.delivery_scope(),
        )

        def read_prior(_sid: str) -> str:
            self.save_limit(2)
            return "previous answer"

        self.swarm.last_assistant_text = read_prior
        self.mention("3", "2")
        self.assertEqual(len(self.swarm.started), 1)
        self.assertIn("previous answer", self.swarm.started[0]["prompt"])

    def test_limit_change_during_unlimited_claim_does_not_reserve_a_resume(self) -> None:
        self.thread("1")
        self.thread("2", alive=False)
        self.save_limit(0)
        with self.store.write_tx() as db:
            db.create_function("lower_limit", 0, lambda: self.save_limit(1))
            db.execute(
                "CREATE TEMP TRIGGER lower_limit AFTER UPDATE ON dispatch_queue "
                "WHEN NEW.status = 'resuming' BEGIN SELECT lower_limit(); END"
            )
        event = self.mention("3", "2")
        self.assertEqual(self.swarm.resumed, [])
        self.assertEqual(self.store.event_disposition(event["event_key"]), "queued")
        self.assertEqual(self.store.count_in_flight_threads(), 1)

        with self.store.write_tx() as db:
            db.execute("DROP TRIGGER lower_limit")
        self.save_limit(0)
        self.b.pump_dispatch_queue_once(1010)
        self.assertEqual(self.swarm.resumed, ["2"])
