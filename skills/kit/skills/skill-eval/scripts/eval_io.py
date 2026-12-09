"""Shared constants, IO, git, and cases.md parsing for skill-eval."""
from __future__ import annotations

import json
import os
import re
import secrets
import subprocess
from pathlib import Path

FAMILIES = ("Claude", "GPT", "Gemini")
VS_ARMS = ("baseline", "placebo")
RUNS = (1, 2, 3)
ARMS_PER_CASE = len(VS_ARMS) + 1
PLACEBO_RATIO_BOUNDS = (0.75, 1.25)
CHECK_TIMEOUT_S = 60
CTRL_RE = re.compile(r"[\x00-\x1f\x7f]")


def err(message: str) -> SystemExit:
    return SystemExit(f"eval_run: {CTRL_RE.sub('', message)}")


def run_git(cwd: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", "-C", str(cwd), *args],
        capture_output=True, text=True, check=False,
    )


def parse_cases(cases_md: Path, skill_name: str) -> list[dict]:
    if not cases_md.is_file():
        raise err(f"missing cases file: {cases_md}")

    blocks = re.split(r"(?m)^##\s+case:[ \t]*", cases_md.read_text(encoding="utf-8"))
    if len(blocks) < 2:
        raise err(f"no '## case:' sections found in {cases_md}")

    name_pat = re.compile(rf"(?i)\b{re.escape(skill_name)}\b")
    cases: list[dict] = []
    field_map = (("source", "Source:"), ("task", "Task:"), ("files", "Files:"), ("check", "Check (script):"))

    for raw in blocks[1:]:
        lines = raw.splitlines()
        case_name = lines[0].strip() if lines else ""
        if not case_name:
            raise err("empty case name after '## case:'")

        fields: dict = {"name": case_name, "source": "", "task": "", "files": "none", "check": "none", "expect": []}
        active_key: str | None = None

        for line in lines[1:]:
            stripped = line.strip()
            if stripped.startswith("## "):
                break
            if stripped.startswith("Expect:"):
                active_key = "expect"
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
    mode = 0o600 if private else 0o644
    tmp_path = path.parent / f".{path.name}.{secrets.token_hex(6)}.tmp"
    fd = os.open(tmp_path, os.O_WRONLY | os.O_CREAT | os.O_EXCL, mode)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(json.dumps(data, indent=2) + "\n")
        os.replace(tmp_path, path)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise
