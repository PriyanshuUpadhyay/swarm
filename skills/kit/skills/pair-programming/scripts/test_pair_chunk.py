#!/usr/bin/env python3
"""Tests for skills/kit/skills/pair-programming/scripts/pair_chunk.py."""
from __future__ import annotations

import json
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "pair_chunk.py"


def git(repo: Path, *args: str) -> None:
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True)


def config_repo(repo: Path) -> None:
    git(repo, "config", "user.email", "t@example.com")
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "commit.gpgsign", "false")


class PairChunkTests(unittest.TestCase):
    def setUp(self) -> None:
        td = tempfile.TemporaryDirectory(prefix="test-pair-chunk-")
        self.addCleanup(td.cleanup)
        self.tmp = Path(td.name)

        self.remote = self.tmp / "origin.git"
        self.repo = self.tmp / "repo"
        self.scratch = self.tmp / "scratch"
        self.scratch.mkdir()

        subprocess.run(["git", "init", "--bare", "-q", "-b", "main", str(self.remote)], check=True)
        self.repo.mkdir()
        git(self.repo, "init", "-q", "-b", "main")
        config_repo(self.repo)

        (self.repo / "a.txt").write_text("one\ntwo", encoding="utf-8")  # no trailing newline
        git(self.repo, "add", "a.txt")
        git(self.repo, "commit", "-q", "-m", "initial")
        git(self.repo, "remote", "add", "origin", str(self.remote))
        git(self.repo, "push", "-q", "-u", "origin", "main")

    def cli(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-I", str(SCRIPT), *args],
            capture_output=True, text=True, check=False,
        )

    def test_base_reports_behind_and_fails_on_unborn_head(self) -> None:
        other = self.tmp / "other"
        subprocess.run(["git", "clone", "-q", str(self.remote), str(other)], check=True)
        config_repo(other)
        (other / "b.txt").write_text("upstream\n", encoding="utf-8")
        git(other, "add", "b.txt")
        git(other, "commit", "-q", "-m", "upstream helper")
        git(other, "push", "-q", "origin", "main")

        res = self.cli("base", "--repo", str(self.repo))
        self.assertEqual(res.returncode, 0, res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["behind"], 1)
        self.assertFalse(data["commits_truncated"])
        self.assertTrue(any("upstream helper" in c for c in data["commits"]))

        bad_opt = self.cli("base", "--repo", str(self.repo), "--upstream=--upload-pack=evil")
        self.assertEqual(bad_opt.returncode, 1)
        self.assertIn("must not start with '-'", bad_opt.stderr)

    def test_init_diff_no_eol_apply_and_scoped_commit(self) -> None:
        bad_slug = self.cli("init", "feat/slash", "--repo", str(self.repo), "--date", "2026-12-09")
        self.assertEqual(bad_slug.returncode, 1)
        self.assertIn("invalid slug", bad_slug.stderr)

        init_res = self.cli("init", "demo", "--repo", str(self.repo), "--date", "2026-12-09")
        self.assertEqual(init_res.returncode, 0, init_res.stderr)
        task_file = Path(json.loads(init_res.stdout)["task_file"])
        self.assertIn("Status: active", task_file.read_text(encoding="utf-8"))

        self.assertEqual(self.cli("init", "second", "--repo", str(self.repo), "--date", "2026-12-09").returncode, 1)

        # Multi-file chunk including a target with NO trailing newline + a new file.
        (self.scratch / "a.txt").write_text("one\ntwo-updated", encoding="utf-8")
        (self.scratch / "new.txt").write_text("hello\n", encoding="utf-8")
        diff_res = self.cli(
            "diff", str(task_file), "1", "--scratch", str(self.scratch), "--file", "a.txt", "--file", "new.txt"
        )
        self.assertEqual(diff_res.returncode, 0, diff_res.stderr)

        dinfo = json.loads(diff_res.stdout)
        diff_text = Path(dinfo["diff_path"]).read_text(encoding="utf-8")
        self.assertNotIn(str(self.scratch), diff_text)
        self.assertIn("--- a/a.txt", diff_text)
        self.assertIn("--- /dev/null", diff_text)

        app = self.cli(
            "apply", str(task_file), "1", "--diff", dinfo["diff_path"],
            "--intent", "update a and add new", "--target", "a.txt:2",
        )
        self.assertEqual(app.returncode, 0, app.stderr)
        self.assertEqual((self.repo / "a.txt").read_text(encoding="utf-8"), "one\ntwo-updated")

        # Pre-stage an unrelated file; commit must commit ONLY the --file paths.
        (self.repo / "unrelated.txt").write_text("keep staged\n", encoding="utf-8")
        git(self.repo, "add", "unrelated.txt")

        self.assertEqual(self.cli("commit", str(task_file), "--subject", "x" * 60, "--file", "a.txt").returncode, 1)

        ok_com = self.cli(
            "commit", str(task_file), "--subject", "a: update line and add new.txt",
            "--file", "a.txt", "--file", "new.txt",
        )
        self.assertEqual(ok_com.returncode, 0, ok_com.stderr)
        committed = subprocess.run(
            ["git", "-C", str(self.repo), "show", "--name-only", "--format=", "HEAD"],
            capture_output=True, text=True, check=True,
        ).stdout.splitlines()
        self.assertEqual(sorted(committed), ["a.txt", "new.txt"])


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(PairChunkTests)
    if not unittest.TextTestRunner(verbosity=0).run(suite).wasSuccessful():
        sys.exit(1)
    print("ok")
