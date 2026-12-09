#!/usr/bin/env python3
"""Tests for skills/kit/skills/skill-eval/scripts/eval_run.py."""
import json
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

SCRIPT = Path(__file__).resolve().parent / "eval_run.py"


def run_cli(*args: str, cwd: Path | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        [sys.executable, "-I", str(SCRIPT), *args],
        cwd=cwd,
        capture_output=True,
        text=True,
        check=False,
    )


def init_git_repo(root: Path) -> None:
    subprocess.run(["git", "-C", str(root), "init", "-q"], check=True)
    subprocess.run(["git", "-C", str(root), "config", "user.email", "t@example.com"], check=True)
    subprocess.run(["git", "-C", str(root), "config", "user.name", "Test"], check=True)
    subprocess.run(["git", "-C", str(root), "config", "commit.gpgsign", "false"], check=True)


class EvalRunTests(unittest.TestCase):
    def setUp(self) -> None:
        self.tmp = Path(tempfile.mkdtemp(prefix="test-eval-run-"))
        self.blind_dirs: list[Path] = []
        init_git_repo(self.tmp)
        self.skill_dir = self.tmp / "skills" / "demo-skill"
        (self.skill_dir / "evals").mkdir(parents=True)
        (self.skill_dir / "SKILL.md").write_text("# Demo skill\n" + "word " * 40 + "\n", encoding="utf-8")
        (self.skill_dir / "evals" / "cases.md").write_text(
            "## case: alpha\n"
            "Source: owner, 2026-12-09: \"test\"\n"
            "Task: Parse the input file and emit JSON.\n"
            "Files: none\n"
            "Check (script): python3 -c \"import pathlib; assert pathlib.Path('out.txt').exists()\"\n"
            "Expect:\n"
            "- writes out.txt\n",
            encoding="utf-8",
        )

    def tearDown(self) -> None:
        for b in self.blind_dirs:
            shutil.rmtree(b, ignore_errors=True)
        shutil.rmtree(self.tmp, ignore_errors=True)

    def test_init_rejects_skill_name_in_task_and_bad_placebo_length(self) -> None:
        (self.skill_dir / "evals" / "cases.md").write_text(
            "## case: leaky\n"
            "Task: Run demo-skill on foo.py\n"
            "Expect:\n- works\n",
            encoding="utf-8",
        )
        bad = run_cli("init", str(self.skill_dir), "--date", "2026-12-09")
        self.assertEqual(bad.returncode, 1)
        self.assertIn("mentions skill name", bad.stderr)

        (self.skill_dir / "evals" / "cases.md").write_text(
            "## case: alpha\nTask: Clean input.\nExpect:\n- ok\n", encoding="utf-8"
        )
        short_placebo = self.tmp / "placebo.md"
        short_placebo.write_text("too short", encoding="utf-8")
        bad_p = run_cli("init", str(self.skill_dir), "--placebo", str(short_placebo), "--date", "2026-12-09")
        self.assertEqual(bad_p.returncode, 1)
        self.assertIn("differs >25%", bad_p.stderr)

    def test_blind_sanitizes_in_place_detects_void_and_scores_verdict(self) -> None:
        init_res = run_cli("init", str(self.skill_dir), "--date", "2026-12-09")
        self.assertEqual(init_res.returncode, 0, init_res.stderr)
        info = json.loads(init_res.stdout)
        self.assertEqual(info["pane_count"], 27)
        run_dir = Path(info["run_dir"])

        skill_arm = self.tmp / "arm-skill"
        other_arm = self.tmp / "arm-other"
        skill_arm.mkdir()
        other_arm.mkdir()
        (skill_arm / "out.txt").write_text("ok\n", encoding="utf-8")
        (other_arm / "out.txt").write_text("ok\n", encoding="utf-8")

        # Void baseline: baseline read the skill under test.
        (other_arm / "notes.md").write_text("I read demo-skill/SKILL.md before editing.\n", encoding="utf-8")
        void = run_cli(
            "blind", str(run_dir), "--case", "alpha", "--family", "Claude", "--vs", "baseline",
            "--run", "1", "--skill-dir", str(skill_arm), "--other-dir", str(other_arm),
        )
        self.assertEqual(void.returncode, 1)
        self.assertIn("void: baseline read skill", void.stderr)

        # Clean pair: notes mention skill path + evidence on same line; sanitization keeps evidence.
        (skill_arm / "notes.md").write_text(
            f"Read {self.skill_dir}/SKILL.md first. Checked parser edge case in {skill_arm}/out.txt.\n",
            encoding="utf-8",
        )
        (other_arm / "notes.md").write_text(
            f"Did not read demo-skill. Checked parser edge case in {other_arm}/out.txt.\n",
            encoding="utf-8",
        )
        pair_ids = []
        for r in (1, 2, 3):
            res = run_cli(
                "blind", str(run_dir), "--case", "alpha", "--family", "Claude", "--vs", "baseline",
                "--run", str(r), "--skill-dir", str(skill_arm), "--other-dir", str(other_arm),
            )
            self.assertEqual(res.returncode, 0, res.stderr)
            out = json.loads(res.stdout)
            bdir = Path(out["blind_dir"])
            self.blind_dirs.append(bdir)
            pair_ids.append(out["pair_id"])
            self.assertEqual(out["script_a"], 0)
            self.assertEqual(out["script_b"], 0)
            for side in ("A", "B"):
                notes = (bdir / side / "notes.md").read_text(encoding="utf-8")
                self.assertIn("Checked parser edge case", notes)
                self.assertNotIn("demo-skill", notes)

        keys = json.loads((run_dir / "keys.json").read_text(encoding="utf-8"))
        # Record 2 skill wins + 1 tie -> majority win; <3 cases -> weak-keep.
        for idx, pid in enumerate(pair_ids):
            winner = keys[pid]["skill_letter"] if idx < 2 else "tie"
            rec = run_cli("record", str(run_dir), "--pair", pid, "--winner", winner, "--note", "solid")
            self.assertEqual(rec.returncode, 0, rec.stderr)

        ver = run_cli("verdict", str(run_dir))
        self.assertEqual(ver.returncode, 0, ver.stderr)
        vdata = json.loads(ver.stdout)
        self.assertEqual(vdata["verdict"], "weak-keep")
        self.assertEqual(vdata["cells"]["alpha"]["Claude"]["baseline"], "win")

        results_md = self.skill_dir / "evals" / "results.md"
        app = run_cli(
            "append-results", str(run_dir), str(results_md),
            "--model", "Claude=claude-sonnet-5-5:high", "--trigger", "Claude=pass",
        )
        self.assertEqual(app.returncode, 0, app.stderr)
        rows = [ln for ln in results_md.read_text(encoding="utf-8").splitlines() if ln.startswith("| 2026-12-09")]
        self.assertEqual(len(rows), 1)
        self.assertEqual(rows[0].count("|"), 12)  # 11 columns

    def test_majority_tie_and_split_verdict(self) -> None:
        init_res = run_cli("init", str(self.skill_dir), "--date", "2026-12-09")
        run_dir = Path(json.loads(init_res.stdout)["run_dir"])
        # Direct keys/grades check for win+tie+loss -> tie and Claude win + GPT loss -> split.
        keys = {
            "c1": {"case": "alpha", "family": "Claude", "vs": "baseline", "run": 1, "skill_letter": "A"},
            "c2": {"case": "alpha", "family": "Claude", "vs": "baseline", "run": 2, "skill_letter": "A"},
            "c3": {"case": "alpha", "family": "Claude", "vs": "baseline", "run": 3, "skill_letter": "A"},
            "g1": {"case": "alpha", "family": "GPT", "vs": "baseline", "run": 1, "skill_letter": "B"},
            "g2": {"case": "alpha", "family": "GPT", "vs": "baseline", "run": 2, "skill_letter": "B"},
            "g3": {"case": "alpha", "family": "GPT", "vs": "baseline", "run": 3, "skill_letter": "B"},
        }
        (run_dir / "keys.json").write_text(json.dumps(keys), encoding="utf-8")
        # Win + tie + loss on Claude -> tie; 2 losses on GPT -> fix.
        grades = {
            "c1": {"winner": "A", "note": ""}, "c2": {"winner": "tie", "note": ""}, "c3": {"winner": "B", "note": ""},
            "g1": {"winner": "A", "note": ""}, "g2": {"winner": "A", "note": ""}, "g3": {"winner": "B", "note": ""},
        }
        (run_dir / "grades.json").write_text(json.dumps(grades), encoding="utf-8")
        v1 = json.loads(run_cli("verdict", str(run_dir)).stdout)
        self.assertEqual(v1["cells"]["alpha"]["Claude"]["baseline"], "tie")
        self.assertEqual(v1["verdict"], "fix")

        # Claude 2 wins + GPT 2 losses -> split.
        grades["c3"] = {"winner": "A", "note": ""}
        (run_dir / "grades.json").write_text(json.dumps(grades), encoding="utf-8")
        v2 = json.loads(run_cli("verdict", str(run_dir)).stdout)
        self.assertEqual(v2["verdict"], "split")


if __name__ == "__main__":
    suite = unittest.defaultTestLoader.loadTestsFromTestCase(EvalRunTests)
    result = unittest.TextTestRunner(verbosity=0).run(suite)
    if not result.wasSuccessful():
        sys.exit(1)
    print("ok")
