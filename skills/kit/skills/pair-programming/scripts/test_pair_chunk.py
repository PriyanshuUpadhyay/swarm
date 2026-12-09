#!/usr/bin/env python3
"""Tests for skills/kit/skills/pair-programming/scripts/pair_chunk.py."""
from __future__ import annotations

import json
import os
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "pair_chunk.py"


def git(cwd: Path, *args: str) -> str:
    return subprocess.run(
        ["git", "-C", str(cwd), *args],
        capture_output=True, text=True, check=True,
    ).stdout.strip()


def config_repo(repo: Path) -> None:
    git(repo, "config", "user.email", "test@example.com")
    git(repo, "config", "user.name", "Test")
    git(repo, "config", "commit.gpgsign", "false")


class PairChunkTests(unittest.TestCase):
    def setUp(self) -> None:
        td = tempfile.TemporaryDirectory(prefix="test-pair-chunk-")
        self.addCleanup(td.cleanup)
        self.tmp = Path(td.name)

        self.remote = self.tmp / "remote.git"
        subprocess.run(["git", "init", "--bare", "-b", "main", "-q", str(self.remote)], check=True)
        self.repo = self.tmp / "repo"
        subprocess.run(["git", "clone", "-q", str(self.remote), str(self.repo)], check=True)
        config_repo(self.repo)
        (self.repo / "a.txt").write_text("one\ntwo", encoding="utf-8")
        (self.repo / "q.sql").write_text("SELECT 1;\n-- old comment\nSELECT 2;\n", encoding="utf-8")
        (self.repo / "win.txt").write_bytes(b"l1\r\nl2\r\nl3\r\n")
        (self.repo / "latin.txt").write_bytes(b"caf\xe9 one\ntwo\n")
        run_sh = self.repo / "run.sh"
        run_sh.write_text("#!/bin/sh\necho old\n", encoding="utf-8")
        os.chmod(run_sh, 0o755)
        git(self.repo, "add", "a.txt", "q.sql", "win.txt", "latin.txt", "run.sh")
        git(self.repo, "commit", "-q", "-m", "initial")
        git(self.repo, "push", "-q", "-u", "origin", "main")

        self.scratch = self.tmp / "scratch"
        self.scratch.mkdir()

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

        unborn = self.tmp / "unborn"
        unborn.mkdir()
        git(unborn, "init", "-b", "main", "-q")
        git(unborn, "remote", "add", "origin", str(self.remote))
        git(unborn, "fetch", "-q", "origin")
        unborn_res = self.cli("base", "--repo", str(unborn), "--upstream", "origin/main", "--no-fetch")
        self.assertEqual(unborn_res.returncode, 1)
        self.assertIn("rev-list failed", unborn_res.stderr)

    def test_init_diff_sql_mode_apply_and_scoped_commit(self) -> None:
        bad_slug = self.cli("init", "feat/slash", "--repo", str(self.repo), "--date", "2026-12-09")
        self.assertEqual(bad_slug.returncode, 1)
        self.assertIn("invalid slug", bad_slug.stderr)

        for bad in ("../../escape", "20261209"):
            bad_date = self.cli("init", "demo", "--repo", str(self.repo), "--date", bad)
            self.assertEqual(bad_date.returncode, 1)
            self.assertIn("invalid --date", bad_date.stderr)

        init_res = self.cli("init", "demo", "--repo", str(self.repo), "--date", "2026-12-09")
        self.assertEqual(init_res.returncode, 0, init_res.stderr)
        task_file = Path(json.loads(init_res.stdout)["task_file"])
        self.assertIn("Status: active", task_file.read_text(encoding="utf-8"))

        self.assertEqual(self.cli("init", "second", "--repo", str(self.repo), "--date", "2026-12-09").returncode, 1)

        # Binary change is explicitly refused instead of reported unchanged; empty new file diffs cleanly.
        (self.repo / "logo.bin").write_bytes(b"\x00\x01old")
        (self.scratch / "logo.bin").write_bytes(b"\x00\x02new")
        bin_res = self.cli("diff", str(task_file), "9", "--scratch", str(self.scratch), "--file", "logo.bin")
        self.assertEqual(bin_res.returncode, 1)
        self.assertIn("binary file differs", bin_res.stderr)

        # Multi-file chunk: no-EOL, SQL comment, CRLF, Latin-1, +x script written 0644, new file, empty file.
        (self.scratch / "a.txt").write_text("one\n++ added line", encoding="utf-8")
        (self.scratch / "q.sql").write_text("SELECT 1;\nSELECT 2;\n", encoding="utf-8")
        (self.scratch / "win.txt").write_bytes(b"l1\r\nL2\r\nl3\r\n")
        (self.scratch / "latin.txt").write_bytes(b"caf\xe9 ONE\ntwo\n")
        (self.scratch / "run.sh").write_text("#!/bin/sh\necho new\n", encoding="utf-8")
        (self.scratch / "new.txt").write_text("hello\n", encoding="utf-8")
        (self.scratch / "empty.txt").write_text("", encoding="utf-8")

        diff_res = self.cli(
            "diff", str(task_file), "1", "--scratch", str(self.scratch),
            "--file", "a.txt", "--file", "q.sql", "--file", "win.txt", "--file", "latin.txt",
            "--file", "run.sh", "--file", "new.txt", "--file", "empty.txt",
        )
        self.assertEqual(diff_res.returncode, 0, diff_res.stderr)
        diff_info = json.loads(diff_res.stdout)
        self.assertEqual(diff_info["files"], ["a.txt", "q.sql", "win.txt", "latin.txt", "run.sh", "new.txt", "empty.txt"])
        self.assertGreater(diff_info["added"], 0)

        diff_bytes = Path(diff_info["diff_path"]).read_bytes()
        self.assertNotIn(str(self.scratch).encode("utf-8"), diff_bytes)
        self.assertIn(b"+++ b/a.txt", diff_bytes)
        self.assertIn(b"+++ added line", diff_bytes)
        self.assertIn(b"--- old comment", diff_bytes)
        self.assertNotIn(b"old mode", diff_bytes)

        apply_res = self.cli(
            "apply", str(task_file), "1", "--diff", diff_info["diff_path"],
            "--intent", "update files", "--target", "a.txt:2",
        )
        self.assertEqual(apply_res.returncode, 0, apply_res.stderr)
        self.assertEqual((self.repo / "a.txt").read_text(encoding="utf-8"), "one\n++ added line")
        self.assertEqual((self.repo / "win.txt").read_bytes(), b"l1\r\nL2\r\nl3\r\n")
        self.assertEqual((self.repo / "latin.txt").read_bytes(), b"caf\xe9 ONE\ntwo\n")
        self.assertEqual((self.repo / "run.sh").stat().st_mode & 0o111, 0o111)

        # Subject of 60 chars and unpunctuated 3-line body must both fail.
        self.assertEqual(self.cli("commit", str(task_file), "--subject", "x" * 60, "--file", "a.txt").returncode, 1)
        self.assertEqual(
            self.cli("commit", str(task_file), "--subject", "ok subject", "--body", "One\nTwo\nThree", "--file", "a.txt").returncode,
            1,
        )

        # Pre-staged unrelated file must NOT be swept into the chunk commit.
        (self.repo / "unrelated.txt").write_text("keep out\n", encoding="utf-8")
        git(self.repo, "add", "unrelated.txt")
        commit_res = self.cli(
            "commit", str(task_file), "--subject", "update files",
            "--file", "a.txt", "--file", "q.sql", "--file", "run.sh", "--file", "new.txt",
        )
        self.assertEqual(commit_res.returncode, 0, commit_res.stderr)
        committed_files = git(self.repo, "show", "--name-only", "--pretty=format:", "HEAD").splitlines()
        self.assertEqual(set(committed_files), {"a.txt", "q.sql", "run.sh", "new.txt"})
        self.assertIn("unrelated.txt", git(self.repo, "diff", "--cached", "--name-only"))


if __name__ == "__main__":
    result = unittest.main(exit=False)
    if result.result.wasSuccessful():
        print("ok")
    sys.exit(0 if result.result.wasSuccessful() else 1)
