"""Shared constants, IO, locking, git, and cases.md parsing for skill-eval."""
from __future__ import annotations

import contextlib
import datetime as dt
import fcntl
import json
import os
import re
import subprocess
import tempfile
from pathlib import Path
from typing import Iterator

FAMILIES = ("Claude", "GPT", "Gemini")
VS_ARMS = ("baseline", "placebo")
RUNS = (1, 2, 3)
SIDES = ("A", "B")
WINNERS = (*SIDES, "tie")
CTRL_RE = re.compile(r"[\x00-\x1f\x7f-\x9f]+")
DATE_RE = re.compile(r"^\d{4}-\d{2}-\d{2}$")


def err(message: str) -> SystemExit:
    return SystemExit(f"eval_run: {CTRL_RE.sub(' ', message).strip()}")


def run_git(cwd: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", "-C", str(cwd), *args],
        capture_output=True, text=True, check=False,
    )


def skill_name_re(skill_name: str) -> re.Pattern[str]:
    return re.compile(rf"\b{re.escape(skill_name)}\b", re.IGNORECASE)


def make_key_entry(
    case: str, family: str, vs: str, run: int, skill_letter: str,
    blind_dir: str = "", script_a: int | str | None = None, script_b: int | str | None = None,
) -> dict:
    return {
        "case": case, "family": family, "vs": vs, "run": run,
        "skill_letter": skill_letter, "blind_dir": blind_dir,
        "script_a": script_a, "script_b": script_b,
    }


def make_grade_entry(winner: str, note: str = "") -> dict:
    return {"winner": winner, "note": note}


def validate_date(raw: str | None) -> str:
    if not raw:
        return dt.date.today().isoformat()
    if not DATE_RE.fullmatch(raw):
        raise err(f"invalid --date (expected YYYY-MM-DD): {raw}")
    try:
        dt.date.fromisoformat(raw)
    except ValueError as exc:
        raise err(f"invalid --date calendar value: {raw}") from exc
    return raw


@contextlib.contextmanager
def run_lock(run_dir: Path) -> Iterator[None]:
    lock_path = run_dir / ".lock"
    lock_path.parent.mkdir(parents=True, exist_ok=True)
    with lock_path.open("a+", encoding="utf-8") as fh:
        fcntl.flock(fh.fileno(), fcntl.LOCK_EX)
        try:
            yield
        finally:
            fcntl.flock(fh.fileno(), fcntl.LOCK_UN)


def parse_cases(cases_md: Path, skill_name: str) -> list[dict]:
    if not cases_md.is_file():
        raise err(f"missing cases file: {cases_md}")

    blocks = re.split(r"(?m)^##\s+case:[ \t]*", cases_md.read_text(encoding="utf-8"))
    if len(blocks) < 2:
        raise err(f"no '## case:' sections found in {cases_md}")

    name_pat = skill_name_re(skill_name)
    cases: list[dict] = []
    seen_names: set[str] = set()
    field_map = (("task", "Task:"), ("check", "Check (script):"))
    stop_prefixes = ("Source:", "Files:")

    for raw in blocks[1:]:
        lines = raw.splitlines()
        case_name = lines[0].strip() if lines else ""
        if not case_name:
            raise err("empty case name after '## case:'")
        if case_name in seen_names:
            raise err(f"duplicate case name '{case_name}' in {cases_md}")
        seen_names.add(case_name)

        fields: dict = {"name": case_name, "task": "", "check": "none", "expect": []}
        active_key: str | None = None

        for line in lines[1:]:
            stripped = line.strip()
            if stripped.startswith("## "):
                break
            if stripped.startswith("Expect:"):
                active_key = "expect"
                continue
            if any(stripped.startswith(p) for p in stop_prefixes):
                active_key = None
                continue

            matched_field = next(((k, p) for k, p in field_map if stripped.startswith(p)), None)
            if matched_field:
                active_key, prefix = matched_field
                fields[active_key] = stripped[len(prefix):].strip()
            elif active_key == "expect" and stripped.startswith("- "):
                fields["expect"].append(stripped[2:].strip())
            elif active_key == "task" and stripped:
                fields["task"] = f"{fields['task']} {stripped}".strip()

        if not fields["task"]:
            raise err(f"case '{case_name}' is missing Task:")
        if name_pat.search(fields["task"]):
            raise err(f"case '{case_name}' Task: mentions skill name '{skill_name}' (voids load test)")
        if not fields["expect"]:
            raise err(f"case '{case_name}' has no Expect: bullets")
        cases.append(fields)

    return cases


def load_json(path: Path) -> dict | None:
    return json.loads(path.read_text(encoding="utf-8")) if path.is_file() else None


def save_json(path: Path, data: dict, private: bool = False) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.", suffix=".tmp")
    tmp_path = Path(tmp)
    try:
        if not private:
            os.fchmod(fd, 0o644)
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(json.dumps(data, indent=2) + "\n")
        os.replace(tmp_path, path)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise


def parse_kv(items: list[str]) -> dict[str, str]:
    out: dict[str, str] = {}
    for item in items:
        if "=" not in item:
            raise err(f"expected key=value, got '{item}'")
        k, v = item.split("=", 1)
        key = k.strip()
        if not key:
            raise err(f"empty key in '{item}'")
        out[key] = v.strip()
    return out


def skill_commit_label(repo_root: Path, skill_dir: Path) -> str:
    head = run_git(repo_root, "rev-parse", "--short", "HEAD")
    if head.returncode != 0:
        return "uncommitted"

    short = head.stdout.strip()
    dirty = run_git(repo_root, "status", "--porcelain", "--", str(skill_dir))
    if dirty.returncode != 0:
        return f"{short}+unknown"
    return f"{short}+dirty" if dirty.stdout.strip() else short
