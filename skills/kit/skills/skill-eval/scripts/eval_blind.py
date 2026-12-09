"""Blinding, leak scanning, check execution, and verdict math for skill-eval."""
from __future__ import annotations

import re
import subprocess
from pathlib import Path

from eval_io import FAMILIES, RUNS, SIDES, VS_ARMS, err, load_json, skill_name_re

MIN_CASES = 3
CHECK_TIMEOUT_S = 60
READ_VERBS = r"(?:read|load|loaded|open|opened|consult|consulted|follow|followed)"
SKIP_VERBS = r"(?:skipped|skip|avoided|avoid)"
NEG_PHRASES = r"(?:do not|don't|did not|didn't|never|without|not|avoided|skipped)"
NEG_MODIFIERS = r"(?:to|ever|actually|even|or|load|open|read)"
GUIDE_REF = r"(?:the guide|SKILL\.md|\b(?:the|this|my|a)\s+(?:skill|baseline|placebo)\b|\bplacebo\b)"

SENTENCE_SPLIT_RE = re.compile(r"(?<=[.!?])(?:\s+|$)")
CLAUSE_SPLIT_RE = re.compile(r"(?<=[.!?])\s+|\n+|,\s*(?:but|yet|however|though|although)\b|;")
LEAD_CLAUSE_RE = re.compile(
    rf"(?i)^(?:(?:first|initially|next)\s*,?\s+)?(?:I\s+)?(?:(?:{NEG_PHRASES})\s+)?"
    rf"(?:{READ_VERBS}|{SKIP_VERBS})\b[^.!?\n]*?{GUIDE_REF}[^.!?\n]*?"
    r"(?:,\s*(?:and\s+then|then|and)|\s+and\s+then)\s+"
)
DISCLOSURE_SENT_RE = re.compile(
    rf"(?i)\b(?:(?:{NEG_PHRASES})\s+)?(?:{READ_VERBS}|{SKIP_VERBS})\b.*{GUIDE_REF}"
)


def sanitize_notes(notes_path: Path, skill_name: str, extra_paths: list[str]) -> None:
    if not notes_path.is_file():
        return

    text = notes_path.read_text(encoding="utf-8", errors="replace")
    for raw in sorted({p for p in extra_paths if p}, key=len, reverse=True):
        text = text.replace(raw, "the working folder")

    text = re.sub(r"[^\s`\"']*/SKILL\.md\b", "the guide", text)
    text = skill_name_re(skill_name).sub("the guide", text)

    out_lines: list[str] = []
    for line in text.splitlines():
        if not line.strip():
            out_lines.append("")
            continue

        kept: list[str] = []
        for sent in SENTENCE_SPLIT_RE.split(line.strip()):
            if not sent:
                continue
            if re.match(r"(?i)^files?\s+read\s*:", sent):
                cleaned = re.sub(r"(?i)\bthe guide\s*,\s*|,\s*the guide\b", "", sent).strip()
                if not re.fullmatch(r"(?i)files?\s+read\s*:\s*(?:the guide)?\.?", cleaned):
                    kept.append(cleaned)
                continue

            trimmed = LEAD_CLAUSE_RE.sub("", sent).strip()
            if trimmed != sent:
                if trimmed:
                    kept.append(trimmed)
                continue

            if not DISCLOSURE_SENT_RE.search(sent):
                kept.append(sent)

        if kept:
            out_lines.append(" ".join(kept))

    notes_path.write_text("\n".join(out_lines) + ("\n" if text.endswith("\n") else ""), encoding="utf-8")


def scan_leaks(blind_dir: Path, skill_name: str, run_dir: Path) -> tuple[list[str], list[str]]:
    name_pat = ("skill name", skill_name_re(skill_name))
    skill_md_pat = ("SKILL.md", re.compile(r"(?i)SKILL\.md"))
    always_hard = (
        ("placebo", re.compile(r"(?i)\bplacebo\b")),
        ("run path", re.compile(re.escape(str(run_dir)))),
    )
    path_arm_pat = ("arm label", re.compile(r"(?i)\b(?:skill|base|baseline)\b"))
    notes_arm_pat = ("arm label", re.compile(r"(?i)(?:\b(?:skill|baseline|base\s+arm)\b|(?<![A-Za-z0-9_])base/|/base\b)"))

    hard_leaks: list[str] = []
    content_warnings: list[str] = []
    roots = {side: blind_dir / side for side in SIDES}

    for side in SIDES:
        other_side = SIDES[1] if side == SIDES[0] else SIDES[0]
        side_root, other_root = roots[side], roots[other_side]

        for file_path in sorted(side_root.rglob("*")):
            sub = file_path.relative_to(side_root).as_posix()
            rel = f"{side}/{sub}"
            other_path = other_root / sub
            path_shared = other_path.exists()

            for label, pat in (name_pat, skill_md_pat, *always_hard, path_arm_pat):
                if pat.search(sub):
                    target = content_warnings if path_shared else hard_leaks
                    target.append(f"{rel} (path: {label})")

            if not file_path.is_file():
                continue
            raw = file_path.read_bytes()
            if b"\x00" in raw[:8192]:
                continue

            is_notes = file_path.name == "notes.md"
            same_bytes = (not is_notes) and other_path.is_file() and other_path.read_bytes() == raw
            content = raw.decode("utf-8", errors="replace")

            if same_bytes:
                for lineno, line in enumerate(content.splitlines(), 1):
                    for label, pat in (name_pat, skill_md_pat, *always_hard):
                        if pat.search(line):
                            content_warnings.append(f"{rel}:{lineno} ({label})")
                continue

            hard_pats = (name_pat, skill_md_pat, *always_hard, notes_arm_pat) if is_notes else (
                always_hard if path_shared else (skill_md_pat, *always_hard)
            )
            warn_pats = () if is_notes else ((name_pat, skill_md_pat) if path_shared else (name_pat,))

            for lineno, line in enumerate(content.splitlines(), 1):
                for label, pat in hard_pats:
                    if pat.search(line):
                        hard_leaks.append(f"{rel}:{lineno} ({label})")
                for label, pat in warn_pats:
                    if pat.search(line):
                        content_warnings.append(f"{rel}:{lineno} ({label})")

    return hard_leaks, content_warnings


def baseline_read_skill(notes_text: str, skill_name: str, live_skill_dir: str | None = None) -> bool:
    neg_read = re.compile(rf"(?i)\b{NEG_PHRASES}\b(?:\s+{NEG_MODIFIERS}){{0,2}}\s+\b{READ_VERBS}\b")
    pos = re.compile(rf"(?i)\b{READ_VERBS}\b")
    skill_ref = re.compile(re.escape(live_skill_dir)) if live_skill_dir else skill_name_re(skill_name)

    for clause in CLAUSE_SPLIT_RE.split(notes_text):
        if skill_ref.search(clause) and pos.search(clause) and not neg_read.search(clause):
            return True
    return False


def run_check_script(check_cmd: str, cwd: Path) -> int | str | None:
    if not check_cmd or check_cmd.lower() == "none":
        return None
    if "`" in check_cmd or "<kit root>" in check_cmd:
        return "skipped (template/prose; pass --check-cmd)"

    try:
        proc = subprocess.run(
            check_cmd, shell=True, cwd=cwd, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
            check=False, timeout=CHECK_TIMEOUT_S,
        )
        return proc.returncode
    except subprocess.TimeoutExpired:
        return f"timeout ({CHECK_TIMEOUT_S}s)"


def majority_outcome(outcomes: list[str]) -> str:
    wins = outcomes.count("win")
    losses = outcomes.count("loss")
    if wins * 2 > len(outcomes):
        return "win"
    if losses * 2 > len(outcomes):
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
