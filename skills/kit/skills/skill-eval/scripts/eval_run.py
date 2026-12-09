#!/usr/bin/env python3
"""Deterministic helpers for the skill-eval workflow (stdlib-only, python3 -I).

The agent owns case design, runs, and blind grading; this script owns case linting,
baseline snapshots, coin-flip blinding, in-place notes sanitization, leak scanning,
majority-of-3 verdict math, and 11-column evals/results.md recording.
"""
import argparse
import datetime as dt
import json
import os
import re
import secrets
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

FAMILIES = ("Claude", "GPT", "Gemini")
VS_ARMS = ("baseline", "placebo")


def fail(message: str) -> None:
    print(f"eval_run: {message}", file=sys.stderr)
    raise SystemExit(1)


def git(cwd: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", "-C", str(cwd), *args],
        capture_output=True,
        text=True,
        check=False,
    )


def ensure_tmp_excluded(repo_root: Path) -> None:
    common = git(repo_root, "rev-parse", "--git-common-dir")
    if common.returncode != 0:
        return
    common_dir = Path(common.stdout.strip())
    if not common_dir.is_absolute():
        common_dir = (repo_root / common_dir).resolve()
    exclude = common_dir / "info" / "exclude"
    exclude.parent.mkdir(parents=True, exist_ok=True)
    lines = exclude.read_text(encoding="utf-8").splitlines() if exclude.exists() else []
    if "/tmp/" not in [line.strip() for line in lines]:
        with exclude.open("a", encoding="utf-8") as fh:
            if lines and lines[-1] != "":
                fh.write("\n")
            fh.write("/tmp/\n")


def parse_cases(cases_md: Path, skill_name: str) -> list[dict]:
    if not cases_md.is_file():
        fail(f"missing cases file: {cases_md}")
    text = cases_md.read_text(encoding="utf-8")
    blocks = re.split(r"(?m)^##\s+case:\s*", text)
    if len(blocks) < 2:
        fail(f"no '## case:' sections found in {cases_md}")
    name_pat = re.compile(rf"(?i)\b{re.escape(skill_name)}\b")
    cases = []
    for raw in blocks[1:]:
        lines = raw.splitlines()
        case_name = lines[0].strip()
        if not case_name:
            fail("empty case name after '## case:'")
        fields = {"name": case_name, "source": "", "task": "", "files": "none", "check": "none", "expect": []}
        in_expect = False
        for line in lines[1:]:
            stripped = line.strip()
            if stripped.startswith("## "):
                break
            if stripped.startswith("Expect:"):
                in_expect = True
                continue
            if in_expect:
                if stripped.startswith("- "):
                    fields["expect"].append(stripped[2:].strip())
                elif stripped and re.match(r"^[A-Za-z ()]+:", stripped):
                    in_expect = False
            if not in_expect:
                for key, prefix in (
                    ("source", "Source:"),
                    ("task", "Task:"),
                    ("files", "Files:"),
                    ("check", "Check (script):"),
                ):
                    if stripped.startswith(prefix):
                        fields[key] = stripped[len(prefix):].strip()
        if not fields["task"]:
            fail(f"case '{case_name}' is missing Task:")
        if name_pat.search(fields["task"]):
            fail(f"case '{case_name}' Task: mentions skill name '{skill_name}' (voids load test)")
        if not fields["expect"]:
            fail(f"case '{case_name}' has no Expect: bullets")
        cases.append(fields)
    return cases


def cmd_init(args: argparse.Namespace) -> None:
    skill_dir = Path(args.skill_dir).resolve()
    skill_md = skill_dir / "SKILL.md"
    if not skill_md.is_file():
        fail(f"missing {skill_md}")
    skill_name = skill_dir.name
    cases = parse_cases(skill_dir / "evals" / "cases.md", skill_name)

    if args.placebo:
        placebo_path = Path(args.placebo).resolve()
        if not placebo_path.is_file():
            fail(f"missing placebo file: {placebo_path}")
        skill_len = len(skill_md.read_text(encoding="utf-8"))
        placebo_len = len(placebo_path.read_text(encoding="utf-8"))
        ratio = placebo_len / max(skill_len, 1)
        if not (0.75 <= ratio <= 1.25):
            fail(f"placebo length {placebo_len} differs >25% from SKILL.md length {skill_len} (ratio {ratio:.2f})")

    top = git(skill_dir, "rev-parse", "--show-toplevel")
    repo_root = Path(top.stdout.strip()).resolve() if top.returncode == 0 else skill_dir.parent
    ensure_tmp_excluded(repo_root)
    date_str = args.date or dt.date.today().isoformat()
    run_dir = repo_root / "tmp" / "skill-eval" / f"{skill_name}-{date_str}"
    run_dir.mkdir(parents=True, exist_ok=True)

    baseline_snapshot = None
    if top.returncode == 0:
        rel = skill_md.relative_to(repo_root).as_posix()
        show = git(repo_root, "show", f"{args.baseline_ref}:{rel}")
        if show.returncode == 0:
            snap_path = run_dir / "baseline" / "SKILL.md"
            snap_path.parent.mkdir(parents=True, exist_ok=True)
            snap_path.write_text(show.stdout, encoding="utf-8")
            baseline_snapshot = str(snap_path)

    state = {
        "skill": skill_name,
        "skill_dir": str(skill_dir),
        "repo_root": str(repo_root),
        "date": date_str,
        "baseline_ref": args.baseline_ref,
        "baseline_snapshot": baseline_snapshot,
        "cases": cases,
    }
    (run_dir / "state.json").write_text(json.dumps(state, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({
        "run_dir": str(run_dir),
        "skill": skill_name,
        "cases": [c["name"] for c in cases],
        "pane_count": len(cases) * 3 * 3 * 3,
        "baseline_snapshot": baseline_snapshot,
    }))


def load_json(path: Path, default):
    return json.loads(path.read_text(encoding="utf-8")) if path.is_file() else default


def save_json(path: Path, data, mode: int | None = None) -> None:
    path.write_text(json.dumps(data, indent=2) + "\n", encoding="utf-8")
    if mode is not None:
        os.chmod(path, mode)


def sanitize_notes(notes_path: Path, skill_name: str, extra_paths: list[str]) -> None:
    if not notes_path.is_file():
        return
    text = notes_path.read_text(encoding="utf-8")
    # Replace explicit paths longest-first before short tokens so subpaths stay neutral.
    for raw in sorted({p for p in extra_paths if p}, key=len, reverse=True):
        text = text.replace(raw, "the working folder")
    text = re.sub(r"[^\s`\"']*/SKILL\.md\b", "the guide", text)
    text = re.sub(rf"(?i)\b{re.escape(skill_name)}\b", "the guide", text)
    # Remove only standalone sentences disclosing whether a guide/skill/baseline/placebo was read.
    out_lines = []
    read_disclosure = re.compile(
        r"(?i)(?:^|(?<=[.!?]\s))[^.!?\n]*\b(?:read|loaded|did not read|did not load|skipped)\b"
        r"[^.!?\n]*\b(?:the guide|skill|baseline|placebo)\b[^.!?\n]*[.!?]?\s*"
    )
    for line in text.splitlines():
        cleaned = read_disclosure.sub("", line).strip()
        if cleaned or not line.strip():
            out_lines.append(cleaned)
    notes_path.write_text("\n".join(out_lines) + ("\n" if text.endswith("\n") else ""), encoding="utf-8")


def scan_leaks(blind_dir: Path, skill_name: str, run_dir: Path) -> list[str]:
    patterns = [
        ("skill name", re.compile(rf"(?i)\b{re.escape(skill_name)}\b")),
        ("arm label", re.compile(r"(?i)\b(?:baseline|placebo)\b")),
        ("run path", re.compile(re.escape(str(run_dir)))),
    ]
    leaks = []
    for file_path in sorted(blind_dir.rglob("*")):
        if not file_path.is_file():
            continue
        try:
            content = file_path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue
        rel = file_path.relative_to(blind_dir).as_posix()
        for lineno, line in enumerate(content.splitlines(), 1):
            for label, pat in patterns:
                if pat.search(line):
                    leaks.append(f"{rel}:{lineno} ({label})")
    return leaks


def run_check_script(check_cmd: str, cwd: Path) -> int | None:
    if not check_cmd or check_cmd.lower() == "none":
        return None
    proc = subprocess.run(check_cmd, shell=True, cwd=cwd, capture_output=True, text=True, check=False)
    return proc.returncode


def cmd_blind(args: argparse.Namespace) -> None:
    run_dir = Path(args.run_dir).resolve()
    state = load_json(run_dir / "state.json", None)
    if not state:
        fail(f"missing state.json in {run_dir}")
    skill_name = state["skill"]
    case = next((c for c in state["cases"] if c["name"] == args.case), None)
    if not case:
        fail(f"unknown case '{args.case}'")
    skill_arm = Path(args.skill_dir).resolve()
    other_arm = Path(args.other_dir).resolve()
    if not skill_arm.is_dir() or not other_arm.is_dir():
        fail("both --skill-dir and --other-dir must exist")

    if args.vs == "baseline" and not state.get("baseline_snapshot"):
        other_notes = other_arm / "notes.md"
        if other_notes.is_file():
            notes_text = other_notes.read_text(encoding="utf-8")
            void_pat = re.compile(
                rf"(?i)(?<!not\s)(?<!never\s)(?<!without\s)\b(?:read|loaded)\b[^\n]*\b{re.escape(skill_name)}(?:/SKILL\.md)?\b"
            )
            if void_pat.search(notes_text):
                fail("void: baseline read skill")

    skill_letter = secrets.choice("AB")
    other_letter = "B" if skill_letter == "A" else "A"
    pair_id = f"{args.case}__{args.family}__{args.vs}__r{args.run}"

    blind_dir = Path(tempfile.mkdtemp(prefix=f"blind-{args.run}-"))
    dest = {skill_letter: blind_dir / skill_letter, other_letter: blind_dir / other_letter}
    shutil.copytree(skill_arm, dest[skill_letter])
    shutil.copytree(other_arm, dest[other_letter])

    extra_paths = [str(skill_arm), str(other_arm), str(run_dir), state["skill_dir"]]
    for letter in ("A", "B"):
        sanitize_notes(blind_dir / letter / "notes.md", skill_name, extra_paths)

    leaks = scan_leaks(blind_dir, skill_name, run_dir)
    if leaks:
        shutil.rmtree(blind_dir, ignore_errors=True)
        fail("blinding leak detected: " + ", ".join(leaks[:10]))

    script_a = run_check_script(case["check"], blind_dir / "A")
    script_b = run_check_script(case["check"], blind_dir / "B")

    keys_path = run_dir / "keys.json"
    keys = load_json(keys_path, {})
    keys[pair_id] = {
        "case": args.case,
        "family": args.family,
        "vs": args.vs,
        "run": args.run,
        "skill_letter": skill_letter,
        "blind_dir": str(blind_dir),
        "script_a": script_a,
        "script_b": script_b,
    }
    save_json(keys_path, keys, mode=0o600)
    print(json.dumps({
        "pair_id": pair_id,
        "blind_dir": str(blind_dir),
        "script_a": script_a,
        "script_b": script_b,
    }))


def cmd_record(args: argparse.Namespace) -> None:
    run_dir = Path(args.run_dir).resolve()
    keys = load_json(run_dir / "keys.json", {})
    if args.pair not in keys:
        fail(f"unknown pair id '{args.pair}'")
    grades_path = run_dir / "grades.json"
    grades = load_json(grades_path, {})
    grades[args.pair] = {"winner": args.winner, "note": args.note or ""}
    save_json(grades_path, grades)
    print(json.dumps({"recorded": args.pair, "winner": args.winner}))


def majority_outcome(outcomes: list[str]) -> str:
    wins = outcomes.count("win")
    losses = outcomes.count("loss")
    if wins > losses and wins >= len(outcomes) / 2:
        return "win"
    if losses > wins and losses >= len(outcomes) / 2:
        return "loss"
    return "tie"


def compute_verdict(run_dir: Path) -> dict:
    state = load_json(run_dir / "state.json", None)
    keys = load_json(run_dir / "keys.json", {})
    grades = load_json(run_dir / "grades.json", {})
    if not state:
        fail(f"missing state.json in {run_dir}")

    grouped: dict[tuple[str, str, str], list[str]] = {}
    notes: dict[tuple[str, str], list[str]] = {}
    for pair_id, meta in keys.items():
        if pair_id not in grades:
            continue
        winner = grades[pair_id]["winner"]
        if winner == "tie":
            outcome = "tie"
        elif winner == meta["skill_letter"]:
            outcome = "win"
        else:
            outcome = "loss"
        grouped.setdefault((meta["case"], meta["family"], meta["vs"]), []).append(outcome)
        if grades[pair_id].get("note"):
            notes.setdefault((meta["case"], meta["family"]), []).append(grades[pair_id]["note"])

    cells = {}
    for (case, family, vs), outcomes in sorted(grouped.items()):
        cells.setdefault(case, {}).setdefault(family, {})[vs] = majority_outcome(outcomes)

    has_split = False
    has_loss = False
    has_win = False
    for case, fam_map in cells.items():
        case_outcomes = [res for vs_map in fam_map.values() for res in vs_map.values()]
        if "win" in case_outcomes and "loss" in case_outcomes:
            has_split = True
        if "loss" in case_outcomes:
            has_loss = True
        if "win" in case_outcomes:
            has_win = True

    if has_split:
        verdict = "split"
    elif has_loss:
        verdict = "fix"
    elif not has_win:
        verdict = "cut"
    elif len(state["cases"]) < 3:
        verdict = "weak-keep"
    else:
        verdict = "keep"

    return {
        "skill": state["skill"],
        "date": state["date"],
        "verdict": verdict,
        "cells": cells,
        "notes": {f"{k[0]}::{k[1]}": "; ".join(v) for k, v in notes.items()},
    }


def cmd_verdict(args: argparse.Namespace) -> None:
    print(json.dumps(compute_verdict(Path(args.run_dir).resolve()), indent=2))


def parse_kv(items: list[str]) -> dict[str, str]:
    out = {}
    for item in items or []:
        if "=" not in item:
            fail(f"expected key=value, got '{item}'")
        k, v = item.split("=", 1)
        out[k.strip()] = v.strip()
    return out


def cmd_append_results(args: argparse.Namespace) -> None:
    run_dir = Path(args.run_dir).resolve()
    state = load_json(run_dir / "state.json", None)
    summary = compute_verdict(run_dir)
    models = parse_kv(args.model)
    triggers = parse_kv(args.trigger)
    commit_proc = git(Path(state["repo_root"]), "rev-parse", "--short", "HEAD")
    commit = commit_proc.stdout.strip() if commit_proc.returncode == 0 else "uncommitted"
    baseline_label = state["baseline_ref"] if state.get("baseline_snapshot") else "no-skill"

    results_path = Path(args.results_md).resolve()
    header = "| date | skill commit | baseline | case | family | model | effort | trigger | vs baseline | vs placebo | grader note |"
    sep = "|---|---|---|---|---|---|---|---|---|---|---|"
    if not results_path.exists():
        results_path.parent.mkdir(parents=True, exist_ok=True)
        results_path.write_text(f"# Eval results: {state['skill']}\n\n{header}\n{sep}\n", encoding="utf-8")

    rows = []
    for case, fam_map in sorted(summary["cells"].items()):
        for family, vs_map in sorted(fam_map.items()):
            model_spec = models.get(family, "unknown:unknown")
            model, effort = model_spec.split(":", 1) if ":" in model_spec else (model_spec, "-")
            trigger = triggers.get(family, "not-run")
            note = summary["notes"].get(f"{case}::{family}", "-").replace("|", "/") or "-"
            row = (
                f"| {state['date']} | {commit} | {baseline_label} | {case} | {family} | "
                f"{model} | {effort} | {trigger} | {vs_map.get('baseline', '-')} | "
                f"{vs_map.get('placebo', '-')} | {note} |"
            )
            rows.append(row)

    with results_path.open("a", encoding="utf-8") as fh:
        for row in rows:
            fh.write(row + "\n")
    print(json.dumps({"appended": len(rows), "path": str(results_path)}))


def main() -> None:
    parser = argparse.ArgumentParser(description="Deterministic helper for skill-eval runs.")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_init = sub.add_parser("init")
    p_init.add_argument("skill_dir")
    p_init.add_argument("--baseline-ref", default="HEAD")
    p_init.add_argument("--placebo")
    p_init.add_argument("--date")
    p_init.set_defaults(func=cmd_init)

    p_blind = sub.add_parser("blind")
    p_blind.add_argument("run_dir")
    p_blind.add_argument("--case", required=True)
    p_blind.add_argument("--family", choices=FAMILIES, required=True)
    p_blind.add_argument("--vs", choices=VS_ARMS, required=True)
    p_blind.add_argument("--run", type=int, choices=(1, 2, 3), required=True)
    p_blind.add_argument("--skill-dir", required=True)
    p_blind.add_argument("--other-dir", required=True)
    p_blind.set_defaults(func=cmd_blind)

    p_rec = sub.add_parser("record")
    p_rec.add_argument("run_dir")
    p_rec.add_argument("--pair", required=True)
    p_rec.add_argument("--winner", choices=("A", "B", "tie"), required=True)
    p_rec.add_argument("--note")
    p_rec.set_defaults(func=cmd_record)

    p_ver = sub.add_parser("verdict")
    p_ver.add_argument("run_dir")
    p_ver.set_defaults(func=cmd_verdict)

    p_app = sub.add_parser("append-results")
    p_app.add_argument("run_dir")
    p_app.add_argument("results_md")
    p_app.add_argument("--model", action="append", default=[])
    p_app.add_argument("--trigger", action="append", default=[])
    p_app.set_defaults(func=cmd_append_results)

    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
