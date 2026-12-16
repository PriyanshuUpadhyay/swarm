"""PR reviews use the repository-bound automated checkout, never a generic branch."""

from __future__ import annotations

import threading
from unittest import mock

import flow_github
import flow_queue
from test_bridge_fixtures import DispatchCase, make_pr


class FlowPrTests(DispatchCase):
    def test_review_uses_repository_bound_checkout(self) -> None:
        self.store.set_meta("github_seeded", "1")
        self.github.prs = [make_pr(17, "abc")]
        self.b.run_github_poll_once(1000)
        self.b.pump_dispatch_queue_once(1060)
        self.assertEqual(self.swarm.started[0]["place"], {
            "kind": "flow-pr", "number": 17, "repo": "acme/demo",
        })

    def test_mismatched_repository_or_invalid_number_cannot_launch(self) -> None:
        self.store.set_meta("github_seeded", "1")
        other = make_pr(17, "abc")
        other["url"] = "https://github.com/other/repo/pull/17"
        self.github.prs = [other, make_pr(0, "bad")]
        self.b.run_github_poll_once(1000)
        self.b.pump_dispatch_queue_once(1060)
        self.assertEqual(self.swarm.started, [])

    def _archived(self, event_key: str) -> dict[str, object] | None:
        with self.store.write_tx() as conn:
            row = conn.execute("SELECT * FROM dispatch_archive WHERE event_key = ?", (event_key,)).fetchone()
            return dict(row) if row else None

    def test_dispatch_archives_payload_for_replay(self) -> None:
        self.store.set_meta("github_seeded", "1")
        self.github.prs = [make_pr(21, "deadbeef1234")]
        self.b.run_github_poll_once(1000)
        self.b.pump_dispatch_queue_once(1060)
        self.assertIsNone(self.store.get_dispatch_event("github_pr:21"))

        archived = self._archived("github_pr:21:deadbeef1234")
        self.assertIsNotNone(archived)
        assert archived is not None
        self.assertEqual(archived["item_key"], "github_pr:21")
        self.assertIn("pr-review.md", str(archived["payload_json"]))

    def test_resend_github_pr_fallback_requeues_failed_thread_and_guards_states(self) -> None:
        # Simulate a pre-archive start_failed PR thread with no dispatch_archive row.
        self.store.save_thread(
            item_key="github_pr:2605",
            source="github_pr",
            status="start_failed",
            github_pr_number=2605,
            github_head_oid="f466f839fe1b",
            chat_title="Review PR #2605",
            now_unix_secs=1000,
        )
        self.store.record_event("github_pr:2605:f466f839fe1b", "github_pr", "rule_spawned", "github_pr:2605", 1000)

        # Reject closed PR and wrong workspace without mutating the thread.
        closed_pr = make_pr(2605, "f466f839fe1b", title="Migrate AI SDK")
        closed_pr["state"] = "MERGED"
        self.github.prs = [closed_pr]
        code, body = self.b.resend_github_pr(pr_number=2605, item_key="github_pr:2605", now_unix_secs=1100)
        self.assertEqual(code, 409)
        self.assertIn("merged", body["error"])
        self.assertEqual(self.store.get_thread("github_pr:2605")["github_head_oid"], "f466f839fe1b")

        code, _ = self.b.resend_github_pr(pr_number=2605, item_key="github_pr:2605@other", now_unix_secs=1100)
        self.assertEqual(code, 409)

        # Open PR succeeds: clears old head gate, queues immediately, and launches on pump.
        self.github.prs = [make_pr(2605, "f466f839fe1b", title="Migrate AI SDK")]
        pause_path = self.root / "paused"
        self.b.config["pause_file"] = str(pause_path)
        pause_path.write_text("paused\n", encoding="utf-8")

        code, body = self.b.resend_github_pr(pr_number=2605, item_key="github_pr:2605", now_unix_secs=1100)
        self.assertEqual(code, 200)
        self.assertEqual(body["status"], "queued")
        queued = self.store.get_dispatch_event("github_pr:2605")
        self.assertIsNotNone(queued)
        assert queued is not None
        self.assertEqual(queued["ready_after_unix_secs"], 1100)
        self.assertIsNotNone(self._archived("github_pr:2605:f466f839fe1b"))

        # Repeating while already queued returns already_queued without mutating.
        code, body = self.b.resend_github_pr(pr_number=2605, item_key="github_pr:2605", now_unix_secs=1105)
        self.assertEqual(code, 200)
        self.assertEqual(body["status"], "already_queued")

        pause_path.unlink()
        dispatched = self.b.pump_dispatch_queue_once(1100)
        self.assertEqual(dispatched, 1)
        self.assertEqual(len(self.swarm.started), 1)
        self.assertEqual(self.swarm.started[0]["place"], {"kind": "flow-pr", "number": 2605, "repo": "acme/demo"})

        # Active ('starting') thread cannot be resent by item_key or by an older dismissed exit.
        self.store.record_event("github_pr:2605:000000000000", "github_pr", "dismissed", None, 900)
        code, _ = self.b.resend_github_pr(pr_number=2605, item_key="github_pr:2605", now_unix_secs=1200)
        self.assertEqual(code, 409)

        code, _ = self.b.resend_github_pr(
            pr_number=2605, item_key="github_pr:2605", event_key="github_pr:2605:000000000000", now_unix_secs=1200
        )
        self.assertEqual(code, 409)

        # Mismatched event_key for another PR is rejected.
        self.store.record_event("github_pr:999:aaaaaaaaaaaa", "github_pr", "dismissed", None, 900)
        code, _ = self.b.resend_github_pr(
            pr_number=888, item_key="github_pr:888", event_key="github_pr:999:aaaaaaaaaaaa", now_unix_secs=1200
        )
        self.assertEqual(code, 400)

    def test_archive_retention_bounds_payloads_and_tombstone_blocks_pr_resend(self) -> None:
        self.store.set_meta("github_seeded", "1")
        self.store.record_event("github_pr:77:deadbeef0000", "github_pr", "dismissed", None, 900)
        with self.store.write_tx() as conn:
            conn.execute(
                "INSERT INTO dispatch_archive(event_key, item_key, source, title, payload_json, archived_unix_secs) "
                "VALUES('github_pr:77:deadbeef0000', 'github_pr:77', 'github_pr', 'PR #77', '', 100)"
            )

        with mock.patch.object(flow_queue, "ARCHIVE_MAX_ROWS", 2):
            for idx, num in enumerate((101, 102, 103), start=1):
                self.github.prs = [make_pr(num, f"sha{num:09d}")]
                self.b.run_github_poll_once(1000 + idx * 10)

        self.assertIsNone(self._archived("github_pr:101:sha000000101"))
        self.assertIsNotNone(self._archived("github_pr:102:sha000000102"))
        self.assertIsNotNone(self._archived("github_pr:103:sha000000103"))
        self.assertIsNotNone(self._archived("github_pr:77:deadbeef0000"))

        # Tombstoned uncertain PR hold cannot be resent by event_key or by item_key at the same head.
        self.store.save_thread(
            item_key="github_pr:77",
            source="github_pr",
            status="start_failed",
            github_pr_number=77,
            github_head_oid="deadbeef0000",
            chat_title="Review PR #77",
            now_unix_secs=900,
        )
        self.github.prs = [make_pr(77, "deadbeef0000", title="PR #77")]

        code, body = self.b.resend_github_pr(
            pr_number=77, item_key="github_pr:77", event_key="github_pr:77:deadbeef0000", now_unix_secs=1300
        )
        self.assertEqual(code, 409)
        self.assertIn("uncertain", body["error"])

        code, body = self.b.resend_github_pr(pr_number=77, item_key="github_pr:77", now_unix_secs=1300)
        self.assertEqual(code, 409)
        self.assertIn("uncertain", body["error"])

        # Tombstoned older exit stays rejected even when the PR has moved to a newer head commit.
        self.github.prs = [make_pr(77, "newhead00000", title="PR #77")]
        code, body = self.b.resend_github_pr(
            pr_number=77, item_key="github_pr:77", event_key="github_pr:77:deadbeef0000", now_unix_secs=1300
        )
        self.assertEqual(code, 409)
        self.assertIn("uncertain", body["error"])

        # Busy ingest_lock times out with 503 within the bounded deadline.
        self.store.save_thread(
            item_key="github_pr:78",
            source="github_pr",
            status="start_failed",
            github_pr_number=78,
            github_head_oid="cafebabe0000",
            chat_title="Review PR #78",
            now_unix_secs=900,
        )
        self.github.prs = [make_pr(78, "cafebabe0000", title="PR #78")]

        with mock.patch.object(flow_github, "RESEND_DEADLINE_SECS", 0.05):
            held = threading.Event()
            release = threading.Event()

            def hold_lock() -> None:
                with self.b.ingest_lock:
                    held.set()
                    release.wait(timeout=2.0)

            holder = threading.Thread(target=hold_lock)
            holder.start()
            self.assertTrue(held.wait(timeout=2.0))

            try:
                code, body = self.b.resend_github_pr(pr_number=78, item_key="github_pr:78", now_unix_secs=1300)
            finally:
                release.set()
                holder.join(timeout=2.0)
        self.assertEqual(code, 503)
        self.assertIn("busy", body["error"])

        # Busy store._lock also honors the bounded deadline and returns 503 without blocking.
        with mock.patch.object(flow_github, "RESEND_DEADLINE_SECS", 0.05):
            held = threading.Event()
            release = threading.Event()

            def hold_store_lock() -> None:
                with self.store._lock:
                    held.set()
                    release.wait(timeout=2.0)

            holder = threading.Thread(target=hold_store_lock)
            holder.start()
            self.assertTrue(held.wait(timeout=2.0))

            try:
                code, body = self.b.resend_github_pr(pr_number=78, item_key="github_pr:78", now_unix_secs=1300)
            finally:
                release.set()
                holder.join(timeout=2.0)
        self.assertEqual(code, 503)
        self.assertIn("busy", body["error"])

        # Non-busy SQLite OperationalError (e.g. read-only DB) logs and returns 500, not 503 busy.
        self.store._conn.execute("PRAGMA query_only = ON")
        try:
            code, body = self.b.resend_github_pr(pr_number=78, item_key="github_pr:78", now_unix_secs=1300)
        finally:
            self.store._conn.execute("PRAGMA query_only = OFF")
        self.assertEqual(code, 500)
        self.assertIn("database error", body["error"])
