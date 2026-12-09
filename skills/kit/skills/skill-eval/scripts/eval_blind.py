"""Blinding, leak scanning, check execution, and verdict math for skill-eval."""
from __future__ import annotations

import re
import subprocess
from pathlib import Path

from eval_io import CHECK_TIMEOUT_S, FAMILIES, MIN_CASES, RUNS, VS_ARMS, err, load_json, skill_name_re

READ_VERBS = r"(?:read|loaded|opened|consulted|followed)"
NEG_PHRASES = r"(?:do not|don't|did not|didn't|never|without|not|avoided|skipped)"
CLAUSE_SPLIT_RE = re.compile(r"(?<=[.!?])\s+|\n+|,\s*(?:but|yet|however|though|although)\b|;")


def sanitize_notes(notes_path: Path, skill_name: str, extra_paths: list[str]) -> None:
    if not notes_path.is_file():
        return

    text = notes_path.read_text(encoding="utf-8", errors="replace")
    for raw in sorted({p for p in extra_paths if p}, key=len, reverse=True):
        text = text.replace(raw, "the working folder")

    text = re.sub(r"[^\s`\"']*/SKILL\.md\b", "the guide", text)
    text = skill_name_re(skill_name).sub("the guide", text)

    read_disclosure = re.compile(
        rf"(?i)(?:^|(?<=[.!?]\s))[^.!?\n]*\b(?:{READ_VERBS}|{NEG_PHRASES})\b"
        r"[^.!?\n]*(?:the guide|SKILL\.md|\b(?:the|this|my|a)\s+(?:skill|baseline|placebo)\b|\bplacebo\b)"
        r"[^.!?\n]*[.!?]?\s*"
    )
    out_lines = []
    for line in text.splitlines():
        cleaned = read_disclosure.sub("", line).strip()
        if cleaned or not line.strip():
            out_lines.append(cleaned)

    notes_path.write_text("\n".join(out_lines) + ("\n" if text.endswith("\n") else ""), encoding="utf-8")


def scan_leaks(blind_dir: Path, skill_name: str, run_dir: Path) -> list[str]:
    always_patterns = (
        ("skill name", skill_name_re(skill_name)),
        ("SKILL.md/placebo", re.compile(r"(?i)(?:SKILL\.md|\bplacebo\b)")),
        ("run path", re.compile(re.escape(str(run_dir)))),
    )
    path_arm_pat = ("arm label", re.compile(r"(?i)\b(?:skill|base|baseline)\b"))
    notes_arm_pat = ("arm label", re.compile(r"(?i)(?:\b(?:skill|baseline|base\s+arm)\b|(?<![A-Za-z0-9_])base/|/base\b)"))
    leaks: list[str] = []

    for file_path in sorted(blind_dir.rglob("*")):
        rel = file_path.relative_to(blind_dir).as_posix()
        for label, pat in (*always_patterns, path_arm_pat):
            if pat.search(rel):
                leaks.append(f"{rel} (path: {label})")

        if not file_path.is_file():
            continue
        raw = file_path.read_bytes()
        if b"\x00" in raw[:8192]:
            continue
        content = raw.decode("utf-8", errors="replace")
        file_patterns = (*always_patterns, notes_arm_pat) if file_path.name == "notes.md" else always_patterns

        for lineno, line in enumerate(content.splitlines(), 1):
            for label, pat in file_patterns:
                if pat.search(line):
                    leaks.append(f"{rel}:{lineno} ({label})")

    return leaks


def baseline_read_skill(notes_text: str, skill_name: str, live_skill_dir: str | None = None) -> bool:
    neg = re.compile(rf"(?i)\b{NEG_PHRASES}\b")
    pos = re.compile(rf"(?i)\b{READ_VERBS}\b")
    if live_skill_dir:
        skill_ref = re.compile(re.escape(live_skill_dir))
    else:
        skill_ref = skill_name_re(skill_name)

    for clause in CLAUSE_SPLIT_RE.split(notes_text):
        if skill_ref.search(clause) and pos.search(clause) and not neg.search(clause):
            return True
    return False


def run_check_script(check_cmd: str, cwd: Path) -> int | str | None:
    if not check_cmd or check_cmd.lower() == "none":
        return None
    if "`" in check_cmd or "<kit root>" in check_cmd:
        return "skipped (template/prose; pass --check-cmd)"

    try:
        proc = subprocess.run(
            check_cmd, shell=True, cwd=cwd, capture_output=True, text=True,
            check=False, timeout=CHECK_TIMEOUT_S,
        )
        return proc.returncode
    except subprocess.TimeoutExpired:
        return f"timeout ({CHECK_TIMEOUT_S}s)"


def majority_outcome(outcomes: list[str]) -> str:
    wins = outcomes.count("win")
    losses = outcomes.count("loss")
    if wins > losses and wins >= len(outcomes) / 2:
        return "win"
    if losses > wins and losses >= len(outcomes) / 2:
        return "loss"
    return "tie"


def compute_verdict(run_dir: Path, allow_partial: bool = False) -> dict:
    state = load_json(run_dir / "state.json")
    keys = load_json(run_dir / "keys.json")
    grades = load_json(run_dir / "grades.json")
    if not state:
        raise err(f"missing state.json in {run_dir}")
    if not keys or not grades:
        raise err("no recorded grades yet; cannot compute verdict")

    grouped: dict[tuple[str, str, str], list[str]] = {}
    notes: dict[tuple[str, str], list[str]] = {}
    for pair_id, meta in keys.items():
        if pair_id not in grades:
            continue
        winner = grades[pair_id]["winner"]
        outcome = "tie" if winner == "tie" else ("win" if winner == meta["skill_letter"] else "loss")
        grouped.setdefault((meta["case"], meta["family"], meta["vs"]), []).append(outcome)
        if grades[pair_id]["note"]:
            notes.setdefault((meta["case"], meta["family"]), []).append(grades[pair_id]["note"])

    if not grouped:
        raise err("no recorded grades match keys.json")

    if not allow_partial:
        for case in state["cases"]:
            for family in FAMILIES:
                for vs in VS_ARMS:
                    count = len(grouped.get((case["name"], family, vs), ()))
                    if count < len(RUNS):
                        raise err(
                            f"cell ({case['name']}, {family}, {vs}) has {count}/{len(RUNS)} runs "
                            f"(pass --partial to score early)"
                        )

    cells: dict = {}
    for (case, family, vs), outcomes in sorted(grouped.items()):
        cells.setdefault(case, {}).setdefault(family, {})[vs] = majority_outcome(outcomes)

    has_split = False
    has_loss = False
    has_win = False
    for fam_map in cells.values():
        for vs in VS_ARMS:
            fam_outcomes = [vs_map[vs] for vs_map in fam_map.values() if vs in vs_map]
            if "win" in fam_outcomes and "loss" in fam_outcomes:
                has_split = True
            if "loss" in fam_outcomes:
                has_loss = True
            if "win" in fam_outcomes:
                has_win = True

    if has_split:
        verdict = "split"
    elif has_loss:
        verdict = "fix"
    elif not has_win:
        verdict = "cut"
    elif len(state["cases"]) < MIN_CASES:
        verdict = "weak-keep"
    else:
        verdict = "keep"

    return {
        "skill": state["skill"], "date": state["date"], "verdict": verdict,
        "cells": cells, "notes": {f"{k[0]}::{k[1]}": "; ".join(v) for k, v in notes.items()},
    }
