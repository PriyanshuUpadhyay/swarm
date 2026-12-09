"""Blinding, leak scanning, check execution, and verdict math for skill-eval."""
from __future__ import annotations

import re
import subprocess
from pathlib import Path

from eval_io import CHECK_TIMEOUT_S, RUNS, VS_ARMS, err, load_json, run_git

RESULTS_HEADER = (
    "| date | skill commit | baseline | case | family | model | effort "
    "| trigger | vs baseline | vs placebo | grader note |"
)
RESULTS_SEP = "|---|---|---|---|---|---|---|---|---|---|---|"


def sanitize_notes(notes_path: Path, skill_name: str, extra_paths: list[str]) -> None:
    if not notes_path.is_file():
        return

    text = notes_path.read_text(encoding="utf-8")
    for raw in sorted({p for p in extra_paths if p}, key=len, reverse=True):
        text = text.replace(raw, "the working folder")

    text = re.sub(r"[^\s`\"']*/SKILL\.md\b", "the guide", text)
    text = re.sub(rf"(?i)\b{re.escape(skill_name)}\b", "the guide", text)

    read_disclosure = re.compile(
        r"(?i)(?:^|(?<=[.!?]\s))[^.!?\n]*\b(?:read|loaded|opened|did not|didn't|do not|skipped)\b"
        r"[^.!?\n]*\b(?:the guide|skill|base|baseline|placebo)\b[^.!?\n]*[.!?]?\s*"
    )
    out_lines = []
    for line in text.splitlines():
        cleaned = read_disclosure.sub("", line).strip()
        if cleaned or not line.strip():
            out_lines.append(cleaned)

    notes_path.write_text("\n".join(out_lines) + ("\n" if text.endswith("\n") else ""), encoding="utf-8")


def scan_leaks(blind_dir: Path, skill_name: str, run_dir: Path) -> list[str]:
    patterns = (
        ("skill name", re.compile(rf"(?i)\b{re.escape(skill_name)}\b")),
        ("skill/base/arm label", re.compile(r"(?i)\b(?:skill|base|baseline|placebo)\b")),
        ("run path", re.compile(re.escape(str(run_dir)))),
    )
    leaks: list[str] = []

    for file_path in sorted(blind_dir.rglob("*")):
        rel = file_path.relative_to(blind_dir).as_posix()
        for label, pat in patterns:
            if pat.search(rel):
                leaks.append(f"{rel} (path: {label})")

        if not file_path.is_file():
            continue
        try:
            content = file_path.read_text(encoding="utf-8")
        except UnicodeDecodeError:
            continue

        for lineno, line in enumerate(content.splitlines(), 1):
            for label, pat in patterns:
                if pat.search(line):
                    leaks.append(f"{rel}:{lineno} ({label})")

    return leaks


def baseline_read_skill(notes_text: str, skill_name: str) -> bool:
    neg = re.compile(r"(?i)\b(?:do not|don't|did not|didn't|never|without|not|avoided|skipped)\b")
    pos = re.compile(r"(?i)\b(?:read|loaded|opened|consulted|followed)\b")
    skill_ref = re.compile(rf"(?i)(?:\b{re.escape(skill_name)}\b|/{re.escape(skill_name)}/SKILL\.md)")

    for sentence in re.split(r"(?<=[.!?])\s+|\n+", notes_text):
        if skill_ref.search(sentence) and pos.search(sentence) and not neg.search(sentence):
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
        if grades[pair_id].get("note"):
            notes.setdefault((meta["case"], meta["family"]), []).append(grades[pair_id]["note"])

    if not grouped:
        raise err("no recorded grades match keys.json")

    cells: dict = {}
    for (case, family, vs), outcomes in sorted(grouped.items()):
        if not allow_partial and len(outcomes) < len(RUNS):
            raise err(f"cell ({case}, {family}, {vs}) has {len(outcomes)}/{len(RUNS)} runs (pass --partial to score early)")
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
    elif len(state["cases"]) < len(RUNS):
        verdict = "weak-keep"
    else:
        verdict = "keep"

    return {
        "skill": state["skill"], "date": state["date"], "verdict": verdict,
        "cells": cells, "notes": {f"{k[0]}::{k[1]}": "; ".join(v) for k, v in notes.items()},
    }


def parse_kv(items: list[str]) -> dict[str, str]:
    out: dict[str, str] = {}
    for item in items:
        if "=" not in item:
            raise err(f"expected key=value, got '{item}'")
        k, v = item.split("=", 1)
        out[k.strip()] = v.strip()
    return out


def skill_commit_label(repo_root: Path, skill_md: Path) -> str:
    head = run_git(repo_root, "rev-parse", "--short", "HEAD")
    if head.returncode != 0:
        return "uncommitted"

    short = head.stdout.strip()
    dirty = run_git(repo_root, "status", "--porcelain", "--", str(skill_md))
    return f"{short}+dirty" if dirty.stdout.strip() else short
