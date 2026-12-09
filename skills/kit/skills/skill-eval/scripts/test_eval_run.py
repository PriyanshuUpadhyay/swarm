#!/usr/bin/env python3
"""Tests for skills/kit/skills/skill-eval/scripts/eval_run.py."""
from __future__ import annotations

import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
SCRIPT = SCRIPT_DIR / "eval_run.py"
sys.path.insert(0, str(SCRIPT_DIR))
from eval_io import make_grade_entry, make_key_entry  # noqa: E402
from eval_run import RESULTS_HEADER, RESULTS_PIPE_COUNT  # noqa: E402


def init_git_repo(root: Path) -> None:
    for cmd in (
        ("init", "-q"),
        ("config", "user.email", "t@example.com"),
        ("config", "user.name", "Test"),
        ("config", "commit.gpgsign", "false"),
    ):
        subprocess.run(["git", "-C", str(root), *cmd], check=True)


class EvalRunTests(unittest.TestCase):
    def setUp(self) -> None:
        td = tempfile.TemporaryDirectory(prefix="test-eval-run-")
        self.addCleanup(td.cleanup)
        self.tmp = Path(td.name)

        init_git_repo(self.tmp)
        self.skill_dir = self.tmp / "skills" / "demo-skill"
        (self.skill_dir / "evals").mkdir(parents=True)
        (self.skill_dir / "references").mkdir(parents=True)
        (self.skill_dir / "SKILL.md").write_text("# Demo skill\n" + "word " * 40 + "\n", encoding="utf-8")
        (self.skill_dir / "references" / "rules.md").write_text("# Rules v1\n", encoding="utf-8")

        (self.skill_dir / "evals" / "cases.md").write_text(
            "## case: alpha\n"
            "Source: owner, 2026-12-09: \"test\"\n"
            "Task: Parse the input file\n"
            "  and emit JSON.\n"
            "Files: none\n"
            "Check (script): python3 -c \"import pathlib; assert pathlib.Path('out.txt').exists()\"\n"
            "Expect:\n- writes out.txt\n",
            encoding="utf-8",
        )

    def cli(self, *args: str) -> subprocess.CompletedProcess[str]:
        return subprocess.run(
            [sys.executable, "-I", str(SCRIPT), *args],
            capture_output=True, text=True, check=False,
        )

    def test_init_lints_cases_refs_dates_and_folder_baseline(self) -> None:
        skill_md = SCRIPT_DIR.parent / "SKILL.md"
        if skill_md.is_file():
            self.assertIn(RESULTS_HEADER, skill_md.read_text(encoding="utf-8"))

        for bad_date in ("../../x", "20261209"):
            self.assertEqual(self.cli("init", str(self.skill_dir), "--new-skill", "--date", bad_date).returncode, 1)

        (self.skill_dir / "evals" / "cases.md").write_text("## case:\n", encoding="utf-8")
        bare = self.cli("init", str(self.skill_dir), "--new-skill", "--date", "2026-12-09")
        self.assertEqual(bare.returncode, 1)
        self.assertIn("empty case name", bare.stderr)

        (self.skill_dir / "evals" / "cases.md").write_text(
            "## case: dup\nTask: One.\nExpect:\n- ok\n## case: dup\nTask: Two.\nExpect:\n- ok\n", encoding="utf-8"
        )
        self.assertEqual(self.cli("init", str(self.skill_dir), "--new-skill", "--date", "2026-12-09").returncode, 1)

        (self.skill_dir / "evals" / "cases.md").write_text(
            "## case: leaky\nTask: First line clean\n  then use demo-skill here.\nExpect:\n- ok\n", encoding="utf-8"
        )
        self.assertEqual(self.cli("init", str(self.skill_dir), "--new-skill", "--date", "2026-12-09").returncode, 1)

        (self.skill_dir / "evals" / "cases.md").write_text("## case: alpha\nTask: Clean.\nExpect:\n- ok\n", encoding="utf-8")
        subprocess.run(["git", "-C", str(self.tmp), "add", "."], check=True)
        subprocess.run(["git", "-C", str(self.tmp), "commit", "-q", "-m", "add skill"], check=True)

        self.assertEqual(self.cli("init", str(self.skill_dir), "--baseline-ref", "HEADD").returncode, 1)
        same = self.cli("init", str(self.skill_dir))
        self.assertEqual(same.returncode, 1)
        self.assertIn("identical to HEAD", same.stderr)

        # Editing only references/ triggers a full-folder baseline snapshot (including references/rules.md).
        (self.skill_dir / "references" / "rules.md").write_text("# Rules v2\n", encoding="utf-8")
        changed = self.cli("init", str(self.skill_dir), "--date", "2026-12-09")
        self.assertEqual(changed.returncode, 0, changed.stderr)
        snap = Path(json.loads(changed.stdout)["baseline_snapshot"])
        self.assertEqual((snap.parent / "references" / "rules.md").read_text(encoding="utf-8"), "# Rules v1\n")

    def test_blind_leaks_void_evidence_and_results_append(self) -> None:
        info = json.loads(self.cli("init", str(self.skill_dir), "--new-skill", "--date", "2026-12-09").stdout)
        run_dir = Path(info["run_dir"])
        self.assertEqual(info["pane_count"], 27)
        self.assertEqual(self.cli("verdict", str(run_dir)).returncode, 1)

        # record on a mistyped run_dir must fail cleanly without creating a folder.
        typo_dir = self.tmp / "missing-run"
        self.assertEqual(self.cli("record", str(typo_dir), "--pair", "p1", "--winner", "A").returncode, 1)
        self.assertFalse(typo_dir.exists())

        skill_arm, other_arm = self.tmp / "arm-skill", self.tmp / "arm-other"
        skill_arm.mkdir()
        other_arm.mkdir()
        for arm in (skill_arm, other_arm):
            (arm / "out.txt").write_text("ok\n", encoding="utf-8")
            (arm / "calc.py").write_text("base = 10\n", encoding="utf-8")
            # Shared repo/SKILL.md paths in BOTH arms must warn, not hard-fail blinding.
            (arm / ".agents" / "skills" / "verify-app").mkdir(parents=True)
            (arm / ".agents" / "skills" / "verify-app" / "SKILL.md").write_text("# Verify\n", encoding="utf-8")

        # Clause-level void: 'did not hesitate to read' must still void baseline.
        (other_arm / "notes.md").write_text("I did not hesitate to read demo-skill/SKILL.md first.\n", encoding="utf-8")
        void = self.cli(
            "blind", str(run_dir), "--case", "alpha", "--family", "Claude", "--vs", "baseline",
            "--run", "1", "--skill-dir", str(skill_arm), "--other-dir", str(other_arm),
        )
        self.assertEqual(void.returncode, 1)
        self.assertIn("void: baseline read skill", void.stderr)

        # Unique filename leak in only ONE arm ("demo-skill-out.txt") must hard-fail blinding.
        (other_arm / "notes.md").write_text(
            "Do not read the skill demo-skill. The timeout was not fixed by demo-skill.\n", encoding="utf-8"
        )
        (skill_arm / "notes.md").write_text(
            f"I read {self.skill_dir}/SKILL.md and then edited parser.py to reject empty input.\n"
            f"Files read: {self.skill_dir}/SKILL.md, parser.py.\n",
            encoding="utf-8",
        )
        leaky_file = skill_arm / "demo-skill-out.txt"
        leaky_file.write_text("x\n", encoding="utf-8")

        self.assertEqual(
            self.cli(
                "blind", str(run_dir), "--case", "alpha", "--family", "Claude", "--vs", "baseline",
                "--run", "1", "--skill-dir", str(skill_arm), "--other-dir", str(other_arm),
            ).returncode,
            1,
        )
        leaky_file.unlink()

        # Clean pair keeps parser.py + task evidence, enforces 0o600 on keys.json, and requires --partial when incomplete.
        pair_ids = []
        for r in (1, 2, 3):
            out = json.loads(self.cli(
                "blind", str(run_dir), "--case", "alpha", "--family", "Claude", "--vs", "baseline",
                "--run", str(r), "--skill-dir", str(skill_arm), "--other-dir", str(other_arm),
            ).stdout)
            bdir = Path(out["blind_dir"])
            self.addCleanup(shutil.rmtree, bdir, True)
            pair_ids.append(out["pair_id"])
            self.assertEqual((out["script_a"], out["script_b"]), (0, 0))
            notes_joined = (bdir / "A" / "notes.md").read_text(encoding="utf-8") + (bdir / "B" / "notes.md").read_text(encoding="utf-8")
            self.assertIn("parser.py", notes_joined)
            self.assertIn("timeout was not fixed", notes_joined)

        self.assertEqual((run_dir / "keys.json").stat().st_mode & 0o777, 0o600)
        keys = json.loads((run_dir / "keys.json").read_text(encoding="utf-8"))
        for idx, pid in enumerate(pair_ids):
            winner = keys[pid]["skill_letter"] if idx < 2 else "tie"
            self.assertEqual(
                self.cli("record", str(run_dir), "--pair", pid, "--winner", winner, "--note", "line1\nline2|ok").returncode,
                0,
            )

        self.assertEqual(self.cli("verdict", str(run_dir)).returncode, 1)
        self.assertEqual(self.cli("verdict", str(run_dir), "--partial").returncode, 0)
        self.assertEqual(self.cli("init", str(self.skill_dir), "--new-skill", "--date", "2026-12-09").returncode, 1)

        results_md = self.skill_dir / "evals" / "results.md"
        results_md.write_text("# Old results\n\nSome prose note.", encoding="utf-8")
        self.assertEqual(
            self.cli("append-results", str(run_dir), str(results_md), "--partial", "--model", "Claude=sonnet:high").returncode,
            0,
        )

        results_md.write_text(results_md.read_text(encoding="utf-8").rstrip("\n"), encoding="utf-8")
        self.assertEqual(
            self.cli("append-results", str(run_dir), str(results_md), "--partial", "--model", "Claude=sonnet:high").returncode,
            0,
        )
        rows = [ln for ln in results_md.read_text(encoding="utf-8").splitlines() if ln.startswith("| 2026-12-09")]
        self.assertEqual(len(rows), 2)
        for row in rows:
            self.assertEqual(row.count("|"), RESULTS_PIPE_COUNT)

    def test_placebo_loss_same_family_is_fix_not_split(self) -> None:
        run_dir = Path(json.loads(self.cli("init", str(self.skill_dir), "--new-skill", "--date", "2026-12-09").stdout)["run_dir"])
        keys = {
            f"b{i}": make_key_entry("alpha", "Claude", "baseline", i, "A") for i in (1, 2, 3)
        } | {
            f"p{i}": make_key_entry("alpha", "Claude", "placebo", i, "A") for i in (1, 2, 3)
        }
        grades = {f"b{i}": make_grade_entry("A") for i in (1, 2, 3)} | {
            f"p{i}": make_grade_entry("B") for i in (1, 2, 3)
        }
        (run_dir / "keys.json").write_text(json.dumps(keys), encoding="utf-8")
        (run_dir / "grades.json").write_text(json.dumps(grades), encoding="utf-8")

        v = json.loads(self.cli("verdict", str(run_dir), "--partial").stdout)
        self.assertEqual(v["verdict"], "fix")


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(EvalRunTests)
    if not unittest.TextTestRunner(verbosity=0).run(suite).wasSuccessful():
        sys.exit(1)
    print("ok")
