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
        (self.repo / "Makefile").write_text("all:\n\t@echo ok\n", encoding="utf-8")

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

    def test_start_gates_paths_slug_run_id_and_prior_cap(self) -> None:
        bad_slug = self.cli("start", "cache design", "--workspace", str(self.repo))
        self.assertEqual(bad_slug.returncode, 1)
        self.assertIn("invalid slug", bad_slug.stderr)

        bad_log = self.cli("start", "cache", "--workspace", str(self.repo), "--log-path", str(self.repo / "log.md"))
        self.assertEqual(bad_log.returncode, 1)
        self.assertIn("outside inspected repo", bad_log.stderr)

        bad_id = self.cli("start", "cache", "--workspace", str(self.repo), "--run-id", "../escaped")
        self.assertEqual(bad_id.returncode, 1)
        self.assertIn("invalid --run-id", bad_id.stderr)

        for day in range(1, 23):
            (self.external / f"2026-12-{day:02d}-cache-design.md").write_text("# Prior\n", encoding="utf-8")

        ok = self.cli("start", "cache-design", "--workspace", str(self.repo), "--run-id", "run1", "--prior-dir", str(self.external))
        self.assertEqual(ok.returncode, 0, ok.stderr)

        data = json.loads(ok.stdout)
        self.assertTrue(data["prior_truncated"])
        self.assertEqual(len(data["prior_logs"]), 20)
        self.assertTrue(data["prior_logs"][0].endswith("2026-12-22-cache-design.md"))
        self.assertEqual(Path(data["council_dir"]).stat().st_mode & 0o777, 0o700)

    def test_round_cap_schema_buckets_and_citation_boundaries(self) -> None:
        cdir = Path(json.loads(self.cli("start", "topic", "--workspace", str(self.repo), "--run-id", "run2").stdout)["council_dir"])
        self.assertEqual(self.cli("round-start", str(cdir), "1").returncode, 0)
        self.assertNotEqual(self.cli("round-start", str(cdir), "4").returncode, 0)

        # Round 0 accepts questions-only; Round 1 requires full VERDICT schema and rejects spaced verdict.
        q_only = cdir / "q.md"
        q_only.write_text("Should we keep caching?\n", encoding="utf-8")
        self.assertEqual(self.cli("lint", str(cdir), "0", str(q_only), "--role", "council.claude").returncode, 0)
        self.assertEqual(self.cli("lint", str(cdir), "1", str(q_only), "--role", "council.claude").returncode, 1)

        spaced = cdir / "spaced.md"
        spaced.write_text(
            "ROLE: first-principles\nVERDICT: GO WITH CHANGES\nTOP REASONS:\n- One\n"
            "BIGGEST RISK: latency\nWHAT WOULD CHANGE YOUR MIND: benchmark\n",
            encoding="utf-8",
        )
        self.assertEqual(self.cli("lint", str(cdir), "1", str(spaced), "--role", "council.claude").returncode, 1)

        r1 = cdir / "r1-claude.md"
        r1.write_text(
            "NO QUESTIONS\nROLE: first-principles\nVERDICT: GO-WITH-CHANGES\n"
            "TOP REASONS:\n- Reason one\nBIGGEST RISK: latency\nWHAT WOULD CHANGE YOUR MIND: benchmark\n",
            encoding="utf-8",
        )
        self.assertEqual(self.cli("lint", str(cdir), "1", str(r1), "--role", "council.claude").returncode, 0)
        self.assertEqual(self.cli("lint", str(cdir), "1", str(r1), "--role", "council.gpt").returncode, 1)

        # Same basename in two folders must not collapse; >3 artifacts refused.
        a_dir, b_dir = cdir / "a", cdir / "b"
        a_dir.mkdir()
        b_dir.mkdir()
        (a_dir / "r1.md").write_text("VERDICT: GO\n", encoding="utf-8")
        (b_dir / "r1.md").write_text("VERDICT: NO-GO\n", encoding="utf-8")
        cb = json.loads(self.cli("check-buckets", str(cdir), str(a_dir / "r1.md"), str(b_dir / "r1.md")).stdout)
        self.assertFalse(cb["buckets_match"])
        self.assertEqual(len(cb["verdicts"]), 2)
        self.assertTrue(cb["degraded"])

        extra_1 = cdir / "e1.md"
        extra_2 = cdir / "e2.md"
        extra_1.write_text("VERDICT: GO\n", encoding="utf-8")
        extra_2.write_text("VERDICT: GO\n", encoding="utf-8")
        self.assertEqual(
            self.cli("check-buckets", str(cdir), str(a_dir / "r1.md"), str(b_dir / "r1.md"), str(extra_1), str(extra_2)).returncode,
            1,
        )

        # Round-2/3 citation checks: blank line after heading, outside vs missing diagnostics, extensionless file.
        outside = self.external / "secret.py"
        outside.write_text("x = 1\n", encoding="utf-8")
        barfoo = self.external / "barfoo.py"
        barfoo.write_text("x = 1\n", encoding="utf-8")

        for name, body, expected_msg in (
            ("empty.md", "   \n", "empty"),
            ("uncited-blank.md", "## Conceded\n\n- seat B is right\n", "lacks file:line"),
            ("abs-outside.md", f"- CONCEDED: see {outside}:1\n", "outside pinned roots"),
            ("rel-escape.md", "- REFUTED: see ../external/secret.py:1\n", "outside pinned roots"),
            ("missing.md", "- CONCEDED: see nothere.py:1\n", "file not found"),
            ("oob.md", "- REFUTED: see app.py:99\n", "out of bounds"),
            ("suffix-trick.md", "- CONCEDED: see foo.py:1\n", "file not found"),
        ):
            p = cdir / name
            p.write_text(body, encoding="utf-8")
            res = self.cli("lint", str(cdir), "2", str(p), "--role", "council.claude", "--pinned", str(barfoo))
            self.assertEqual(res.returncode, 1, name)
            self.assertIn(expected_msg, res.stderr, name)

        # Bold colon heading, titled heading, extensionless file, and multi-root fallback all pass.
        pin_dir = self.external / "pin-root"
        pin_dir.mkdir()
        (pin_dir / "app.py").write_text("line\n" * 10, encoding="utf-8")
        heading_ok = cdir / "r2-ok.md"
        heading_ok.write_text(
            "**CONCEDED:**\n- Makefile:1 confirms target\n\n"
            "### REFUTED (to seat B)\n\n- app.py:8 exists in pinned root\n- https://example.com/spec\n\n"
            "**My current verdict:** GO\n- Strongest reason: low latency\n",
            encoding="utf-8",
        )
        self.assertEqual(
            self.cli("lint", str(cdir), "2", str(heading_ok), "--role", "council.claude", "--pinned", str(pin_dir)).returncode,
            0,
        )

    def test_finalize_gates_location_fields_and_cleanup_scope(self) -> None:
        cdir = Path(json.loads(self.cli("start", "topic", "--workspace", str(self.repo), "--run-id", "run3").stdout)["council_dir"])
        valid_body = (
            "# Council log\nCouncil verdict: GO\n## Round-0 Q&A\nNone.\n"
            "## Per-seat trail\nAll GO.\nConvergence round: 1 (wall time 12s)\n"
        )

        # Log inside council scratch dir or inside inspected repo must fail.
        in_scratch = cdir / "log.md"
        in_scratch.write_text(valid_body, encoding="utf-8")
        self.assertEqual(self.cli("finalize", str(cdir), "--log", str(in_scratch)).returncode, 1)

        in_repo = self.repo / "log.md"
        in_repo.write_text(valid_body, encoding="utf-8")
        self.assertEqual(self.cli("finalize", str(cdir), "--log", str(in_repo)).returncode, 1)

        incomplete_log = self.external / "2026-12-09-incomplete.md"
        incomplete_log.write_text("# Council log\nCouncil verdict: GO\n", encoding="utf-8")
        missing_fields = self.cli("finalize", str(cdir), "--log", str(incomplete_log))
        self.assertEqual(missing_fields.returncode, 1)
        self.assertIn("missing required fields", missing_fields.stderr)

        # Cleanup on a non-councils folder holding state.json must be refused; corrupt state.json gives clean error.
        fake_dir = self.tmp / "app-dir"
        fake_dir.mkdir()
        (fake_dir / "state.json").write_text('{"workspace": "' + str(self.repo) + '", "rounds": {}}\n', encoding="utf-8")
        good_log = self.external / "2026-12-09-topic.md"
        good_log.write_text(valid_body, encoding="utf-8")
        bad_clean = self.cli("finalize", str(fake_dir), "--log", str(good_log), "--cleanup")
        self.assertEqual(bad_clean.returncode, 1)
        self.assertTrue(fake_dir.exists())

        corrupt_dir = self.tmp / "corrupt-dir"
        corrupt_dir.mkdir()
        (corrupt_dir / "state.json").write_text("{not-json", encoding="utf-8")
        corrupt_res = self.cli("round-start", str(corrupt_dir), "1")
        self.assertEqual(corrupt_res.returncode, 1)
        self.assertIn("corrupt state.json", corrupt_res.stderr)

        res = self.cli("finalize", str(cdir), "--log", str(good_log), "--cleanup")
        self.assertEqual(res.returncode, 0, res.stderr)
        self.assertFalse(cdir.exists())


if __name__ == "__main__":
    result = unittest.main(exit=False)
    if result.result.wasSuccessful():
        print("ok")
    sys.exit(0 if result.result.wasSuccessful() else 1)
