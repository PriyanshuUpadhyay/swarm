#!/usr/bin/env python3
"""Deterministic CLI entry point for the skill-eval workflow (stdlib-only, python3 -I).

The agent owns case design, runs, and blind grading; this script owns case linting,
baseline snapshots, coin-flip blinding, in-place notes sanitization, leak scanning,
majority-of-3 verdict math, and 11-column evals/results.md recording.
"""
from __future__ import annotations

import argparse
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))

from eval_blind import (
    baseline_read_skill,
    compute_verdict,
    run_check_script,
    sanitize_notes,
    scan_leaks,
)

from eval_io import (
    FAMILIES, RUNS, SIDES, VS_ARMS, WINNERS,
    err, load_json, make_grade_entry, make_key_entry, parse_cases,
    parse_kv, run_git, run_lock, save_json, skill_commit_label, validate_date,
)

ARMS_PER_CASE = len(VS_ARMS) + 1
PLACEBO_RATIO_BOUNDS = (0.75, 1.25)
LEAK_PREVIEW_CAP = 10
RESULTS_HEADER = (
    "| date | skill commit | baseline | case | family | model | effort "
    "| trigger | vs baseline | vs placebo | grader note |"
)
RESULTS_PIPE_COUNT = RESULTS_HEADER.count("|")
RESULTS_SEP = "|" + "---|" * (RESULTS_PIPE_COUNT - 1)


def clean_cell(value: str) -> str:
    return re.sub(r"[\r\n]+", " ", value).replace("|", "/").strip() or "-"


def snapshot_baseline_folder(repo_root: Path, skill_dir: Path, baseline_ref: str, run_dir: Path) -> str | None:
    verify = run_git(repo_root, "rev-parse", "--verify", "--end-of-options", f"{baseline_ref}^{{commit}}")
    if verify.returncode != 0:
        raise err(f"unknown --baseline-ref '{baseline_ref}'")

    rel_dir = skill_dir.relative_to(repo_root).as_posix()
    ls = run_git(repo_root, "ls-tree", "-r", "--name-only", baseline_ref, "--", rel_dir)
    if ls.returncode != 0:
        raise err(f"git ls-tree failed for {baseline_ref}:{rel_dir}: {ls.stderr.strip()}")

    prefix = rel_dir + "/"
    committed: dict[str, bytes] = {}
    for entry in ls.stdout.splitlines():
        if not entry.startswith(prefix):
            continue
        sub = entry[len(prefix):]
        if sub.startswith("evals/"):
            continue
        blob = subprocess.run(
            ["git", "-C", str(repo_root), "show", "--end-of-options", f"{baseline_ref}:{entry}"],
            capture_output=True, check=False,
        )
        if blob.returncode == 0:
            committed[sub] = blob.stdout

    if not committed:
        return None

    working: dict[str, bytes] = {}
    for file_path in sorted(skill_dir.rglob("*")):
        if not file_path.is_file():
            continue
        sub = file_path.relative_to(skill_dir).as_posix()
        if sub.startswith("evals/") or "__pycache__" in file_path.parts:
            continue
        working[sub] = file_path.read_bytes()

    if committed == working:
        raise err(
            f"working skill folder is identical to {baseline_ref}:{rel_dir}; "
            f"pass --new-skill to compare against no skill, or edit the skill first"
        )

    baseline_dir = run_dir / "baseline"
    if baseline_dir.exists():
        shutil.rmtree(baseline_dir)
    for sub, content in committed.items():
        dest = baseline_dir / sub
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(content)

    return str(baseline_dir / "SKILL.md")


def cmd_init(args: argparse.Namespace) -> None:
    skill_dir = Path(args.skill_dir).resolve()
    skill_md = skill_dir / "SKILL.md"
    if not skill_md.is_file():
        raise err(f"missing {skill_md}")

    skill_name = skill_dir.name
    cases = parse_cases(skill_dir / "evals" / "cases.md", skill_name)
    skill_text = skill_md.read_text(encoding="utf-8")

    if args.placebo:
        placebo_path = Path(args.placebo).resolve()
        if not placebo_path.is_file():
            raise err(f"missing placebo file: {placebo_path}")
        ratio = len(placebo_path.read_text(encoding="utf-8")) / max(len(skill_text), 1)
        lo, hi = PLACEBO_RATIO_BOUNDS
        if not (lo <= ratio <= hi):
            raise err(f"placebo length ratio {ratio:.2f} outside {lo}..{hi}")

    top = run_git(skill_dir, "rev-parse", "--show-toplevel")
    repo_root = Path(top.stdout.strip()).resolve() if top.returncode == 0 else skill_dir.parent
    common = run_git(repo_root, "rev-parse", "--git-common-dir")
    if common.returncode == 0:
        cdir = Path(common.stdout.strip())
        exclude = (cdir if cdir.is_absolute() else (repo_root / cdir).resolve()) / "info" / "exclude"
        exclude.parent.mkdir(parents=True, exist_ok=True)
        raw = exclude.read_text(encoding="utf-8", errors="replace") if exclude.exists() else ""
        if "/tmp/" not in [ln.strip() for ln in raw.splitlines()]:
            with exclude.open("a", encoding="utf-8") as fh:
                fh.write(("\n" if raw and not raw.endswith("\n") else "") + "/tmp/\n")

    date_str = validate_date(args.date)
    run_dir = repo_root / "tmp" / "skill-eval" / f"{skill_name}-{date_str}"
    if (run_dir / "keys.json").exists() or (run_dir / "grades.json").exists():
        if not args.force:
            raise err(f"run dir already has keys/grades: {run_dir} (pass --force to reset)")
        (run_dir / "keys.json").unlink(missing_ok=True)
        (run_dir / "grades.json").unlink(missing_ok=True)

    run_dir.mkdir(parents=True, exist_ok=True)
    baseline_snapshot = (
        snapshot_baseline_folder(repo_root, skill_dir, args.baseline_ref, run_dir)
        if not args.new_skill and top.returncode == 0
        else None
    )

    state = {
        "skill": skill_name,
        "skill_dir": str(skill_dir),
        "repo_root": str(repo_root),
        "date": date_str,
        "baseline_ref": args.baseline_ref,
        "baseline_snapshot": baseline_snapshot,
        "cases": cases,
    }
    save_json(run_dir / "state.json", state)

    print(json.dumps({
        "run_dir": str(run_dir),
        "skill": skill_name,
        "cases": [c["name"] for c in cases],
        "pane_count": len(cases) * ARMS_PER_CASE * len(FAMILIES) * len(RUNS),
        "baseline_snapshot": baseline_snapshot,
    }))


def cmd_blind(args: argparse.Namespace) -> None:
    run_dir = Path(args.run_dir).resolve()
    state = load_json(run_dir / "state.json")
    if not state:
        raise err(f"missing state.json in {run_dir}")

    skill_name = state["skill"]
    case = next((c for c in state["cases"] if c["name"] == args.case), None)
    if not case:
        raise err(f"unknown case '{args.case}'")

    skill_arm = Path(args.skill_dir).resolve()
    other_arm = Path(args.other_dir).resolve()
    if not skill_arm.is_dir() or not other_arm.is_dir():
        raise err("both --skill-dir and --other-dir must exist")

    if args.vs == "baseline":
        other_notes = other_arm / "notes.md"
        if other_notes.is_file():
            notes_text = other_notes.read_text(encoding="utf-8", errors="replace")
            live_dir = state["skill_dir"] if state.get("baseline_snapshot") else None
            if baseline_read_skill(notes_text, skill_name, live_skill_dir=live_dir):
                raise err("void: baseline read skill")

    pair_id = f"{args.case}__{args.family}__{args.vs}__r{args.run}"
    keys_path = run_dir / "keys.json"

    with run_lock(run_dir):
        keys = load_json(keys_path) or {}
        grades = load_json(run_dir / "grades.json") or {}
        old_to_remove: Path | None = None
        if pair_id in keys:
            if not args.force:
                raise err(f"pair '{pair_id}' already blinded; pass --force to replace")
            if pair_id in grades:
                raise err(f"pair '{pair_id}' is already graded; refusing to overwrite key")
            old_dir = Path(keys[pair_id]["blind_dir"]).resolve()
            tmp_base = Path(tempfile.gettempdir()).resolve()
            if old_dir.is_dir() and old_dir.is_relative_to(tmp_base) and old_dir.name.startswith("blind-"):
                old_to_remove = old_dir

        skill_letter = secrets.choice(SIDES)
        other_letter = SIDES[1] if skill_letter == SIDES[0] else SIDES[0]
        blind_dir = Path(tempfile.mkdtemp(prefix=f"blind-{args.run}-"))
        shutil.copytree(skill_arm, blind_dir / skill_letter)
        shutil.copytree(other_arm, blind_dir / other_letter)

        extra_paths = [args.skill_dir, args.other_dir, str(skill_arm), str(other_arm), str(run_dir), state["skill_dir"]]
        for letter in SIDES:
            sanitize_notes(blind_dir / letter / "notes.md", skill_name, extra_paths)

        hard_leaks, warnings = scan_leaks(blind_dir, skill_name, run_dir)
        if hard_leaks:
            shutil.rmtree(blind_dir, ignore_errors=True)
            extra = f" (+{len(hard_leaks) - LEAK_PREVIEW_CAP} more)" if len(hard_leaks) > LEAK_PREVIEW_CAP else ""
            raise err("blinding leak detected: " + ", ".join(hard_leaks[:LEAK_PREVIEW_CAP]) + extra)

        check_cmd = args.check_cmd if args.check_cmd is not None else case["check"]
        script_a = run_check_script(check_cmd, blind_dir / SIDES[0])
        script_b = run_check_script(check_cmd, blind_dir / SIDES[1])

        keys[pair_id] = make_key_entry(
            args.case, args.family, args.vs, args.run, skill_letter,
            str(blind_dir), script_a, script_b,
        )
        save_json(keys_path, keys, private=True)
        if old_to_remove:
            shutil.rmtree(old_to_remove, ignore_errors=True)

    print(json.dumps({
        "pair_id": pair_id, "blind_dir": str(blind_dir),
        "script_a": script_a, "script_b": script_b, "warnings": warnings,
    }))


def cmd_record(args: argparse.Namespace) -> None:
    run_dir = Path(args.run_dir).resolve()
    keys_path = run_dir / "keys.json"
    if not keys_path.is_file():
        raise err(f"missing keys.json in {run_dir}")

    with run_lock(run_dir):
        keys = load_json(keys_path) or {}
        if args.pair not in keys:
            raise err(f"unknown pair id '{args.pair}'")

        grades_path = run_dir / "grades.json"
        grades = load_json(grades_path) or {}
        grades[args.pair] = make_grade_entry(args.winner, args.note or "")
        save_json(grades_path, grades)

    print(json.dumps({"recorded": args.pair, "winner": args.winner}))


def cmd_verdict(args: argparse.Namespace) -> None:
    print(json.dumps(compute_verdict(Path(args.run_dir).resolve(), allow_partial=args.partial), indent=2))


def cmd_append_results(args: argparse.Namespace) -> None:
    run_dir = Path(args.run_dir).resolve()
    state = load_json(run_dir / "state.json")
    summary = compute_verdict(run_dir, allow_partial=args.partial)
    models = parse_kv(args.model)
    triggers = parse_kv(args.trigger)

    commit = skill_commit_label(Path(state["repo_root"]), Path(state["skill_dir"]))
    baseline_label = state["baseline_ref"] if state.get("baseline_snapshot") else "no-skill"
    results_path = Path(args.results_md).resolve()

    need_header = True
    need_leading_nl = False
    if not results_path.exists():
        results_path.parent.mkdir(parents=True, exist_ok=True)
        results_path.write_text(f"# Eval results: {state['skill']}\n\n{RESULTS_HEADER}\n{RESULTS_SEP}\n", encoding="utf-8")
        need_header = False
    else:
        raw_existing = results_path.read_text(encoding="utf-8")
        need_leading_nl = bool(raw_existing) and not raw_existing.endswith("\n")
        existing_lines = [ln.strip() for ln in raw_existing.splitlines() if ln.strip()]
        if existing_lines and existing_lines[-1].startswith("|") and existing_lines[-1].count("|") == RESULTS_PIPE_COUNT:
            need_header = False

    rows: list[str] = []
    for case, fam_map in sorted(summary["cells"].items()):
        for family, vs_map in sorted(fam_map.items()):
            model_spec = models.get(family, "unknown:unknown")
            model, effort = model_spec.split(":", 1) if ":" in model_spec else (model_spec, "-")
            cells = (
                state["date"], commit, baseline_label, case, family,
                model, effort, triggers.get(family, "not-run"),
                vs_map.get("baseline", "-"), vs_map.get("placebo", "-"),
                summary["notes"].get(f"{case}::{family}", "-"),
            )
            rows.append("| " + " | ".join(clean_cell(c) for c in cells) + " |")

    with results_path.open("a", encoding="utf-8") as fh:
        if need_leading_nl:
            fh.write("\n")
        if need_header:
            fh.write(f"\n{RESULTS_HEADER}\n{RESULTS_SEP}\n")
        for row in rows:
            fh.write(row + "\n")

    print(json.dumps({"appended": len(rows), "path": str(results_path)}))


def main() -> None:
    parser = argparse.ArgumentParser(description="Deterministic helper for skill-eval runs.")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_init = sub.add_parser("init", help="Lint cases.md, snapshot baseline, and create eval state.")
    p_init.add_argument("skill_dir", help="Skill folder containing SKILL.md and evals/cases.md.")
    p_init.add_argument("--baseline-ref", default="HEAD", help="Git ref for baseline snapshot (default: HEAD).")
    p_init.add_argument("--new-skill", action="store_true", help="Compare against no skill (skip baseline snapshot).")
    p_init.add_argument("--placebo", help="Optional placebo markdown file to check length against SKILL.md.")
    p_init.add_argument("--date", help="Override YYYY-MM-DD run date.")
    p_init.add_argument("--force", action="store_true", help="Reset existing keys/grades in same-day run_dir.")
    p_init.set_defaults(func=cmd_init)

    p_blind = sub.add_parser("blind", help="Coin-flip blind a pair, sanitize notes, and scan for leaks.")
    p_blind.add_argument("run_dir", help="Eval run folder from init.")
    p_blind.add_argument("--case", required=True, help="Case name from cases.md.")
    p_blind.add_argument("--family", choices=FAMILIES, required=True, help="Model family.")
    p_blind.add_argument("--vs", choices=VS_ARMS, required=True, help="Comparison arm (baseline or placebo).")
    p_blind.add_argument("--run", type=int, choices=RUNS, required=True, help=f"Run number ({RUNS[0]}..{RUNS[-1]}).")
    p_blind.add_argument("--skill-dir", required=True, help="Working folder of the skill arm.")
    p_blind.add_argument("--other-dir", required=True, help="Working folder of the baseline/placebo arm.")
    p_blind.add_argument("--check-cmd", help="Override executable shell check command.")
    p_blind.add_argument("--force", action="store_true", help="Replace an existing ungraded blind pair.")
    p_blind.set_defaults(func=cmd_blind)

    p_rec = sub.add_parser("record", help="Record a blind grader winner (A, B, or tie).")
    p_rec.add_argument("run_dir", help="Eval run folder.")
    p_rec.add_argument("--pair", required=True, help="Pair id returned by blind.")
    p_rec.add_argument("--winner", choices=WINNERS, required=True, help="Grader winner.")
    p_rec.add_argument("--note", help="Optional grader note.")
    p_rec.set_defaults(func=cmd_record)

    p_ver = sub.add_parser("verdict", help=f"Unblind grades and compute majority-of-{len(RUNS)} verdict.")
    p_ver.add_argument("run_dir", help="Eval run folder.")
    p_ver.add_argument("--partial", action="store_true", help=f"Allow cells with fewer than {len(RUNS)} graded runs.")
    p_ver.set_defaults(func=cmd_verdict)

    p_app = sub.add_parser("append-results", help="Append rows to evals/results.md.")
    p_app.add_argument("run_dir", help="Eval run folder.")
    p_app.add_argument("results_md", help="Path to evals/results.md.")
    p_app.add_argument("--model", action="append", default=[], help="Family=model:effort mapping.")
    p_app.add_argument("--trigger", action="append", default=[], help="Family=pass|fail|not-run mapping.")
    p_app.add_argument("--partial", action="store_true", help=f"Allow cells with fewer than {len(RUNS)} graded runs.")
    p_app.set_defaults(func=cmd_append_results)

    args = parser.parse_args()
    try:
        args.func(args)
        sys.stdout.flush()
    except BrokenPipeError:
        devnull = os.open(os.devnull, os.O_WRONLY)
        os.dup2(devnull, sys.stdout.fileno())
        os.close(devnull)
        sys.exit(1)


if __name__ == "__main__":
    main()
