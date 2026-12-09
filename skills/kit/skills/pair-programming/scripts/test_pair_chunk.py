#!/usr/bin/env python3
"""Tests for skills/kit/skills/pair-programming/scripts/pair_chunk.py."""
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "pair_chunk.py"


def run_cli(*args: str, cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", str(SCRIPT), *args],
        cwd=cwd,
        capture_output=True,
        text=True,
        check=False,
    )


def git(repo: Path, *args: str) -> None:
    subprocess.run(["git", "-C", str(repo), *args], check=True, capture_output=True, text=True)


class PairChunkTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="test-pair-chunk-"))
        self.remote = self.tmp / "origin.git"
        self.repo = self.tmp / "repo"
        self.scratch = self.tmp / "scratch"
        self.scratch.mkdir()

        subprocess.run(["git", "init", "--bare", "-q", str(self.remote)], check=True)
        self.repo.mkdir()
        git(self.repo, "init", "-q", "-b", "main")
        git(self.repo, "config", "user.email", "t@example.com")
        git(self.repo, "config", "user.name", "Test")
        git(self.repo, "config", "commit.gpgsign", "false")
        (self.repo / "a.txt").write_text("one\ntwo\n", encoding="utf-8")
        git(self.repo, "add", "a.txt")
        git(self.repo, "commit", "-q", "-m", "initial")
        git(self.repo, "remote", "add", "origin", str(self.remote))
        git(self.repo, "push", "-q", "-u", "origin", "main")

    def tearDown(self) -> None:
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_base_reports_behind_commits(self) -> None:
        other = self.tmp / "other"
        subprocess.run(["git", "clone", "-q", str(self.remote), str(other)], check=True)
        git(other, "config", "user.email", "t@example.com")
        git(other, "config", "user.name", "Test")
        git(other, "config", "commit.gpgsign", "false")
        (other / "b.txt").write_text("upstream\n", encoding="utf-8")
        git(other, "add", "b.txt")
        git(other, "commit", "-q", "-m", "upstream helper")
        git(other, "push", "-q", "origin", "main")

        res = run_cli("base", "--repo", str(self.repo))
        self.assertEqual(res.returncode, 0, res.stderr)
        data = json.loads(res.stdout)
        self.assertEqual(data["behind"], 1)
        self.assertTrue(any("upstream helper" in c for c in data["commits"]))

    def test_init_diff_apply_and_commit_multi_file_flow(self) -> None:
        init_res = run_cli("init", "demo", "--repo", str(self.repo), "--date", "2026-12-09")
        self.assertEqual(init_res.returncode, 0, init_res.stderr)
        task_file = Path(json.loads(init_res.stdout)["task_file"])
        text = task_file.read_text(encoding="utf-8")
        self.assertIn("Status: active", text)
        self.assertIn(f"Repository: {self.repo.resolve()}", text)

        # Dual active task refusal.
        dup = run_cli("init", "second", "--repo", str(self.repo), "--date", "2026-12-09")
        self.assertEqual(dup.returncode, 1)
        self.assertIn("already Status: active", dup.stderr)

        # Multi-file chunk: one edited file + one new file.
        (self.scratch / "a.txt").write_text("one\ntwo-updated\n", encoding="utf-8")
        (self.scratch / "new.txt").write_text("hello\n", encoding="utf-8")
        diff_res = run_cli(
            "diff", str(task_file), "1", "--scratch", str(self.scratch),
            "--file", "a.txt", "--file", "new.txt",
        )
        self.assertEqual(diff_res.returncode, 0, diff_res.stderr)
        dinfo = json.loads(diff_res.stdout)
        diff_text = Path(dinfo["diff_path"]).read_text(encoding="utf-8")
        self.assertNotIn(str(self.scratch), diff_text)
        self.assertIn("--- a/a.txt", diff_text)
        self.assertIn("--- /dev/null", diff_text)
        self.assertFalse(dinfo["over_budget"])

        # Apply and check chunk log.
        app_res = run_cli(
            "apply", str(task_file), "1", "--diff", dinfo["diff_path"],
            "--intent", "update a and add new", "--target", "a.txt:2",
        )
        self.assertEqual(app_res.returncode, 0, app_res.stderr)
        self.assertEqual((self.repo / "a.txt").read_text(encoding="utf-8"), "one\ntwo-updated\n")
        self.assertEqual((self.repo / "new.txt").read_text(encoding="utf-8"), "hello\n")
        self.assertIn("| chunk-1 | update a and add new | a.txt:2 | approved |", task_file.read_text(encoding="utf-8"))

        # Commit rejects >60-char subject and succeeds on clean subject.
        bad_com = run_cli(
            "commit", str(task_file), "--subject", "x" * 61, "--file", "a.txt", "--file", "new.txt"
        )
        self.assertEqual(bad_com.returncode, 1)
        self.assertIn("max 60", bad_com.stderr)

        ok_com = run_cli(
            "commit", str(task_file), "--subject", "a: update line and add new.txt",
            "--file", "a.txt", "--file", "new.txt",
        )
        self.assertEqual(ok_com.returncode, 0, ok_com.stderr)
        self.assertTrue(json.loads(ok_com.stdout)["commit"])


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(PairChunkTests)
    result = unittest.TextTestRunner(verbosity=0).run(suite)
    if not result.wasSuccessful():
        sys.exit(1)
    print("ok")
