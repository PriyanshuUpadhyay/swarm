#!/usr/bin/env python3
"""Tests for skills/kit/skills/council/scripts/council.py."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "council.py"


def run_cli(*args: str, env_extra: dict[str, str] | None = None) -> subprocess.CompletedProcess[str]:
    env = dict(os.environ)
    if env_extra:
        env.update(env_extra)
    return subprocess.run(
        [sys.executable, "-I", str(SCRIPT), *args],
        env=env,
        capture_output=True,
        text=True,
        check=False,
    )


class CouncilScriptTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="test-council-"))
        self.repo = self.tmp / "repo"
        self.repo.mkdir()
        subprocess.run(["git", "-C", str(self.repo), "init", "-q"], check=True)
        (self.repo / "app.py").write_text("line1\nline2\nline3\n", encoding="utf-8")
        self.external = self.tmp / "external"
        self.external.mkdir()
        self.env = {"TMPDIR": str(self.tmp / "scratch")}

    def tearDown(self) -> None:
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_start_refuses_in_repo_log_and_finds_prior_logs(self) -> None:
        bad = run_cli(
            "start", "cache-design", "--workspace", str(self.repo),
            "--log-path", str(self.repo / "log.md"), env_extra=self.env,
        )
        self.assertEqual(bad.returncode, 1)
        self.assertIn("outside inspected repo", bad.stderr)

        prior = self.external / "2026-12-01-cache-design.md"
        prior.write_text("# Prior\n", encoding="utf-8")
        ok = run_cli(
            "start", "cache-design", "--workspace", str(self.repo),
            "--run-id", "run1", "--prior-dir", str(self.external), env_extra=self.env,
        )
        self.assertEqual(ok.returncode, 0, ok.stderr)
        data = json.loads(ok.stdout)
        self.assertEqual(data["prior_logs"], [str(prior)])
        cdir = Path(data["council_dir"])
        self.assertEqual(cdir.stat().st_mode & 0o777, 0o700)

    def test_round_cap_schema_and_cross_exam_citation_gate(self) -> None:
        start = json.loads(run_cli(
            "start", "topic", "--workspace", str(self.repo), "--run-id", "run2", env_extra=self.env
        ).stdout)
        cdir = Path(start["council_dir"])

        self.assertEqual(run_cli("round-start", str(cdir), "1", env_extra=self.env).returncode, 0)
        r4 = run_cli("round-start", str(cdir), "4", env_extra=self.env)
        self.assertEqual(r4.returncode, 1)
        self.assertIn("at most 3 rounds", r4.stderr)

        # Round-1 valid vs wrong role method.
        r1 = cdir / "r1-claude.md"
        r1.write_text(
            "NO QUESTIONS\n"
            "ROLE: first-principles\n"
            "VERDICT: GO-WITH-CHANGES\n"
            "TOP REASONS:\n- Reason one\n- Reason two\n"
            "BIGGEST RISK: latency\n"
            "WHAT WOULD CHANGE YOUR MIND: benchmark\n",
            encoding="utf-8",
        )
        self.assertEqual(run_cli("lint", str(cdir), "1", str(r1), "--role", "council.claude").returncode, 0)
        wrong_role = run_cli("lint", str(cdir), "1", str(r1), "--role", "council.gpt")
        self.assertEqual(wrong_role.returncode, 1)
        self.assertIn("evidence-check", wrong_role.stderr)

        # Check-buckets across 2 seats.
        r1_gpt = cdir / "r1-gpt.md"
        r1_gpt.write_text("VERDICT: NO-GO\n", encoding="utf-8")
        cb = json.loads(run_cli("check-buckets", str(cdir), str(r1), str(r1_gpt)).stdout)
        self.assertFalse(cb["buckets_match"])
        self.assertTrue(cb["degraded"])

        # Round-2 citation gate: rejects uncited and out-of-bounds line numbers; accepts real file:line and URL.
        r2_bad = cdir / "r2-bad.md"
        r2_bad.write_text("- CONCEDED: seat B is right about caching\n", encoding="utf-8")
        self.assertEqual(run_cli("lint", str(cdir), "2", str(r2_bad), "--role", "council.claude").returncode, 1)

        r2_oob = cdir / "r2-oob.md"
        r2_oob.write_text("- REFUTED: see app.py:99\n", encoding="utf-8")
        oob = run_cli("lint", str(cdir), "2", str(r2_oob), "--role", "council.claude")
        self.assertEqual(oob.returncode, 1)
        self.assertIn("out of bounds", oob.stderr)

        r2_ok = cdir / "r2-ok.md"
        r2_ok.write_text(
            "- CONCEDED: app.py:2 confirms state is mutable\n"
            "- REFUTED: docs at https://example.com/spec disagree\n",
            encoding="utf-8",
        )
        self.assertEqual(run_cli("lint", str(cdir), "2", str(r2_ok), "--role", "council.claude").returncode, 0)

    def test_finalize_gates_cleanup_on_complete_external_log(self) -> None:
        start = json.loads(run_cli(
            "start", "topic", "--workspace", str(self.repo), "--run-id", "run3", env_extra=self.env
        ).stdout)
        cdir = Path(start["council_dir"])
        log = self.external / "2026-12-09-topic.md"
        log.write_text("incomplete log\n", encoding="utf-8")

        bad = run_cli("finalize", str(cdir), "--log", str(log), "--cleanup")
        self.assertEqual(bad.returncode, 1)
        self.assertTrue(cdir.is_dir())

        log.write_text(
            "## Council verdict: GO (unanimous)\n"
            "Round-0 Q&A: none\n"
            "Converged in Round 1 (wall time: 40s)\n"
            "Per-seat trail:\n- council.claude | first-principles | pi | opus\n",
            encoding="utf-8",
        )
        ok = run_cli("finalize", str(cdir), "--log", str(log), "--cleanup")
        self.assertEqual(ok.returncode, 0, ok.stderr)
        self.assertFalse(cdir.exists())


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(CouncilScriptTests)
    result = unittest.TextTestRunner(verbosity=0).run(suite)
    if not result.wasSuccessful():
        sys.exit(1)
    print("ok")
