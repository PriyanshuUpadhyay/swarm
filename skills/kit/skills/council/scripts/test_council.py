#!/usr/bin/env python3
"""Tests for skills/kit/skills/council/scripts/council.py."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "council.py"


class CouncilScriptTests(unittest.TestCase):
    def setUp(self) -> None:
        td = tempfile.TemporaryDirectory(prefix="test-council-")
        self.addCleanup(td.cleanup)
        self.tmp = Path(td.name)

        self.repo = self.tmp / "repo"
        self.repo.mkdir()
        subprocess.run(["git", "-C", str(self.repo), "init", "-q"], check=True)
        (self.repo / "app.py").write_text("line1\nline2\nline3\n", encoding="utf-8")

        self.external = self.tmp / "external"
        self.external.mkdir()
        scratch = self.tmp / "scratch"
        home = self.tmp / "home"
        scratch.mkdir()
        home.mkdir()
        self.env = dict(os.environ, TMPDIR=str(scratch), HOME=str(home))

    def cli(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-I", str(SCRIPT), *args],
            env=self.env, capture_output=True, text=True, check=False,
        )

    def test_start_gates_paths_run_id_and_finds_prior_logs(self) -> None:
        bad_log = self.cli("start", "cache", "--workspace", str(self.repo), "--log-path", str(self.repo / "log.md"))
        self.assertEqual(bad_log.returncode, 1)
        self.assertIn("outside inspected repo", bad_log.stderr)

        bad_id = self.cli("start", "cache", "--workspace", str(self.repo), "--run-id", "../escaped")
        self.assertEqual(bad_id.returncode, 1)
        self.assertIn("invalid --run-id", bad_id.stderr)

        prior = self.external / "2026-12-01-cache-design.md"
        prior.write_text("# Prior\n", encoding="utf-8")
        ok = self.cli("start", "cache-design", "--workspace", str(self.repo), "--run-id", "run1", "--prior-dir", str(self.external))
        self.assertEqual(ok.returncode, 0, ok.stderr)

        data = json.loads(ok.stdout)
        self.assertEqual(data["prior_logs"], [str(prior)])
        self.assertEqual(Path(data["council_dir"]).stat().st_mode & 0o777, 0o700)

    def test_round_cap_schema_buckets_and_citation_boundaries(self) -> None:
        cdir = Path(json.loads(self.cli("start", "topic", "--workspace", str(self.repo), "--run-id", "run2").stdout)["council_dir"])
        self.assertEqual(self.cli("round-start", str(cdir), "1").returncode, 0)
        self.assertEqual(self.cli("round-start", str(cdir), "4").returncode, 1)

        # Round 0 accepts questions-only; Round 1 requires full VERDICT schema even with "?".
        q_only = cdir / "q.md"
        q_only.write_text("Should we keep caching?\n", encoding="utf-8")
        self.assertEqual(self.cli("lint", str(cdir), "0", str(q_only), "--role", "council.claude").returncode, 0)
        self.assertEqual(self.cli("lint", str(cdir), "1", str(q_only), "--role", "council.claude").returncode, 1)

        r1 = cdir / "r1-claude.md"
        r1.write_text(
            "NO QUESTIONS\nROLE: first-principles\nVERDICT: GO-WITH-CHANGES\n"
            "TOP REASONS:\n- Reason one\nBIGGEST RISK: latency\nWHAT WOULD CHANGE YOUR MIND: benchmark\n",
            encoding="utf-8",
        )
        self.assertEqual(self.cli("lint", str(cdir), "1", str(r1), "--role", "council.claude").returncode, 0)
        self.assertEqual(self.cli("lint", str(cdir), "1", str(r1), "--role", "council.gpt").returncode, 1)

        # Same basename in two folders must not collapse in check-buckets.
        a_dir, b_dir = cdir / "a", cdir / "b"
        a_dir.mkdir()
        b_dir.mkdir()
        (a_dir / "r1.md").write_text("VERDICT: GO\n", encoding="utf-8")
        (b_dir / "r1.md").write_text("VERDICT: NO-GO\n", encoding="utf-8")
        cb = json.loads(self.cli("check-buckets", str(cdir), str(a_dir / "r1.md"), str(b_dir / "r1.md")).stdout)
        self.assertFalse(cb["buckets_match"])
        self.assertEqual(len(cb["verdicts"]), 2)
        self.assertTrue(cb["degraded"])

        # Round-2/3 citation checks: heading form, outside-pinned rejection, separator boundary, and empty reject.
        outside = self.external / "secret.py"
        outside.write_text("x = 1\n", encoding="utf-8")
        barfoo = self.external / "barfoo.py"
        barfoo.write_text("x = 1\n", encoding="utf-8")

        for name, body in (
            ("empty.md", "   \n"),
            ("uncited-heading.md", "CONCEDED:\n- seat B is right\n"),
            ("abs-outside.md", f"- CONCEDED: see {outside}:1\n"),
            ("rel-escape.md", "- REFUTED: see ../external/secret.py:1\n"),
            ("oob.md", "- REFUTED: see app.py:99\n"),
            ("suffix-trick.md", "- CONCEDED: see foo.py:1\n"),
        ):
            p = cdir / name
            p.write_text(body, encoding="utf-8")
            self.assertEqual(
                self.cli("lint", str(cdir), "2", str(p), "--role", "council.claude", "--pinned", str(barfoo)).returncode,
                1, name,
            )

        heading_ok = cdir / "r2-ok.md"
        heading_ok.write_text("CONCEDED:\n- app.py:2 confirms state\nREFUTED:\n- https://example.com/spec\n", encoding="utf-8")
        self.assertEqual(self.cli("lint", str(cdir), "2", str(heading_ok), "--role", "council.claude").returncode, 0)

    def test_finalize_blocks_in_repo_and_in_scratch_logs_before_cleanup(self) -> None:
        cdir = Path(json.loads(self.cli("start", "topic", "--workspace", str(self.repo), "--run-id", "run3").stdout)["council_dir"])
        valid_body = (
            "## Council verdict: GO (unanimous)\nRound-0 Q&A: none\n"
            "Converged in Round 1 (wall time: 40s)\nPer-seat trail:\n- council.claude | first-principles | pi | opus\n"
        )

        in_repo = self.repo / "bad-log.md"
        in_repo.write_text(valid_body, encoding="utf-8")
        self.assertEqual(self.cli("finalize", str(cdir), "--log", str(in_repo), "--cleanup").returncode, 1)
        self.assertTrue(cdir.is_dir())

        in_scratch = cdir / "self-log.md"
        in_scratch.write_text(valid_body, encoding="utf-8")
        self.assertEqual(self.cli("finalize", str(cdir), "--log", str(in_scratch), "--cleanup").returncode, 1)
        self.assertTrue(cdir.is_dir())

        ext_log = self.external / "2026-12-09-topic.md"
        ext_log.write_text(valid_body, encoding="utf-8")
        ok = self.cli("finalize", str(cdir), "--log", str(ext_log), "--cleanup")
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertFalse(cdir.exists())


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(CouncilScriptTests)
    if not unittest.TextTestRunner(verbosity=0).run(suite).wasSuccessful():
        sys.exit(1)
    print("ok")
