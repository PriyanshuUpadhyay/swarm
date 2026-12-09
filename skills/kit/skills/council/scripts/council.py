#!/usr/bin/env python3
"""Deterministic helpers for the council workflow (stdlib-only, python3 -I).

The chair owns brief writing, question filtering, convergence judgment, and synthesis;
this script owns 0700 scratch lifecycle, prior-log lookup, 3-round cap + timing,
Round-1 schema linting, Round-2/3 citation verification, and external log gating.
"""
import argparse
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from pathlib import Path

ROLE_METHOD = {
    "council.claude": "first-principles",
    "council.gpt": "evidence-check",
    "council.gemini": "none",
}
VALID_VERDICTS = {"GO", "GO-WITH-CHANGES", "NO-GO"}
URL_RE = re.compile(r"https?://\S+")
# Matches repo-relative or absolute paths with :line or :start-end.
FILE_LINE_RE = re.compile(r"(?<![A-Za-z0-9_])((?:[~/.A-Za-z0-9_-]+/)*[A-Za-z0-9_.-]+\.[A-Za-z0-9]+):(\d+)(?:-(\d+))?")


def fail(message: str) -> None:
    print(f"council: {message}", file=sys.stderr)
    raise SystemExit(1)


def repo_root_of(workspace: Path) -> Path | None:
    proc = subprocess.run(
        ["git", "-C", str(workspace), "rev-parse", "--show-toplevel"],
        capture_output=True,
        text=True,
        check=False,
    )
    return Path(proc.stdout.strip()).resolve() if proc.returncode == 0 else None


def is_inside(path: Path, parent: Path) -> bool:
    try:
        path.resolve().relative_to(parent.resolve())
        return True
    except ValueError:
        return False


def load_state(council_dir: Path) -> dict:
    path = council_dir / "state.json"
    if not path.is_file():
        fail(f"missing state.json in {council_dir}")
    return json.loads(path.read_text(encoding="utf-8"))


def save_state(council_dir: Path, state: dict) -> None:
    (council_dir / "state.json").write_text(json.dumps(state, indent=2) + "\n", encoding="utf-8")


def cmd_start(args: argparse.Namespace) -> None:
    workspace = Path(args.workspace).resolve()
    if not workspace.is_dir():
        fail(f"workspace does not exist: {workspace}")
    repo_root = repo_root_of(workspace)
    log_path = Path(args.log_path).expanduser().resolve() if args.log_path else None
    if log_path and repo_root and is_inside(log_path, repo_root):
        fail(f"decision log path must be outside inspected repo {repo_root}: {log_path}")

    run_id = args.run_id or f"{args.slug}-{int(time.time())}"
    base = Path(os.environ.get("TMPDIR") or tempfile.gettempdir()) / "councils"
    base.mkdir(parents=True, exist_ok=True)
    council_dir = base / run_id
    council_dir.mkdir(parents=True, exist_ok=True)
    os.chmod(council_dir, 0o700)

    transcript = council_dir / "transcript.md"
    if not transcript.exists():
        transcript.write_text(f"# Council transcript: {args.slug}\n\n", encoding="utf-8")

    prior_matches = []
    prior_dir = Path(args.prior_dir).expanduser() if args.prior_dir else Path.home() / "dotfiles/docs/council"
    if prior_dir.is_dir():
        tokens = [t.lower() for t in re.split(r"[-_]+", args.slug) if len(t) >= 3]
        for md in sorted(prior_dir.glob("*.md")):
            name_low = md.name.lower()
            if args.slug.lower() in name_low or (tokens and all(t in name_low for t in tokens)):
                prior_matches.append(str(md))

    state = {
        "slug": args.slug,
        "run_id": run_id,
        "workspace": str(workspace),
        "repo_root": str(repo_root) if repo_root else None,
        "log_path": str(log_path) if log_path else None,
        "rounds": {},
    }
    save_state(council_dir, state)
    print(json.dumps({
        "council_dir": str(council_dir),
        "transcript": str(transcript),
        "prior_logs": prior_matches,
    }))


def cmd_round_start(args: argparse.Namespace) -> None:
    if args.round > 3:
        fail("round cap exceeded: council allows at most 3 rounds (send no fourth round)")
    if args.round < 0:
        fail("round must be between 0 and 3")
    council_dir = Path(args.council_dir).resolve()
    state = load_state(council_dir)
    key = str(args.round)
    state["rounds"].setdefault(key, {})["started_at"] = time.time()
    save_state(council_dir, state)
    print(json.dumps({"round": args.round, "started_at": state["rounds"][key]["started_at"]}))


def resolve_citation(raw_path: str, start: int, end: int | None, roots: list[Path]) -> tuple[bool, str]:
    candidates = []
    expanded = Path(os.path.expanduser(raw_path))
    if expanded.is_absolute():
        candidates.append(expanded)
    else:
        for root in roots:
            if root.is_file() and (root.name == raw_path or root.as_posix().endswith(raw_path)):
                candidates.append(root)
            elif root.is_dir():
                candidates.append(root / raw_path)
    for cand in candidates:
        if cand.is_file():
            line_count = len(cand.read_text(encoding="utf-8", errors="replace").splitlines())
            last = end if end is not None else start
            if 1 <= start <= last <= max(line_count, 1):
                return True, f"{cand}:{start}"
            return False, f"{raw_path}:{start} out of bounds (file has {line_count} lines)"
    return False, f"{raw_path}:{start} file not found under pinned coordinates"


def lint_round1(text: str, role: str) -> list[str]:
    if not re.search(r"(?m)^VERDICT\s*:", text):
        # Questions-only Round 0 reply is valid when non-empty and contains a question.
        if "?" not in text:
            return ["missing VERDICT: and contains no clarifying question"]
        return []
    errors = []
    role_match = re.search(r"(?m)^ROLE\s*:\s*(\S+)", text)
    expected_method = ROLE_METHOD[role]
    if not role_match:
        errors.append("missing ROLE: line")
    elif role_match.group(1).strip().lower() != expected_method:
        errors.append(f"ROLE '{role_match.group(1)}' does not match expected '{expected_method}' for {role}")

    verdict_match = re.search(r"(?m)^VERDICT\s*:\s*([A-Z-]+)", text)
    if not verdict_match or verdict_match.group(1) not in VALID_VERDICTS:
        errors.append("VERDICT must be GO, GO-WITH-CHANGES, or NO-GO")

    reasons_block = re.search(r"(?ms)^TOP REASONS\s*:(.*?)(?:^BIGGEST RISK\b|\Z)", text)
    if not reasons_block:
        errors.append("missing TOP REASONS: section")
    else:
        items = [
            line for line in reasons_block.group(1).splitlines()
            if re.match(r"^\s*(?:[-*]|\d+[.)])\s+\S", line)
        ]
        if not (1 <= len(items) <= 3):
            errors.append(f"TOP REASONS must have 1 to 3 items (found {len(items)})")

    if not re.search(r"(?m)^BIGGEST RISK\b", text):
        errors.append("missing BIGGEST RISK")
    if not re.search(r"(?m)^WHAT WOULD CHANGE YOUR MIND\b", text):
        errors.append("missing WHAT WOULD CHANGE YOUR MIND")
    return errors


def lint_cross_exam(text: str, roots: list[Path]) -> list[str]:
    errors = []
    for lineno, line in enumerate(text.splitlines(), 1):
        if not re.search(r"\b(CONCEDED|REFUTED)\b", line):
            continue
        if URL_RE.search(line):
            continue
        cites = list(FILE_LINE_RE.finditer(line))
        if not cites:
            errors.append(f"line {lineno}: CONCEDED/REFUTED lacks file:line or URL citation")
            continue
        ok_any = False
        reasons = []
        for match in cites:
            raw_path = match.group(1)
            start = int(match.group(2))
            end = int(match.group(3)) if match.group(3) else None
            ok, detail = resolve_citation(raw_path, start, end, roots)
            if ok:
                ok_any = True
                break
            reasons.append(detail)
        if not ok_any:
            errors.append(f"line {lineno}: invalid citation ({'; '.join(reasons)})")
    return errors


def cmd_lint(args: argparse.Namespace) -> None:
    council_dir = Path(args.council_dir).resolve()
    state = load_state(council_dir)
    artifact = Path(args.artifact).resolve()
    if not artifact.is_file():
        fail(f"artifact not found: {artifact}")
    text = artifact.read_text(encoding="utf-8")

    roots = [Path(state["workspace"])]
    for p in args.pinned or []:
        roots.append(Path(p).expanduser().resolve())

    if args.round in (0, 1):
        errors = lint_round1(text, args.role)
    elif args.round in (2, 3):
        errors = lint_cross_exam(text, roots)
    else:
        fail("round must be 0, 1, 2, or 3")

    if errors:
        fail("; ".join(errors))

    key = str(args.round)
    rinfo = state["rounds"].setdefault(key, {})
    now = time.time()
    elapsed = round(now - rinfo["started_at"], 1) if "started_at" in rinfo else None
    rinfo["last_accepted_at"] = now
    if elapsed is not None:
        rinfo["elapsed_s"] = elapsed
    save_state(council_dir, state)
    print(json.dumps({"ok": True, "artifact": artifact.name, "round": args.round, "elapsed_s": elapsed}))


def cmd_check_buckets(args: argparse.Namespace) -> None:
    verdicts = {}
    for raw in args.artifacts:
        path = Path(raw).resolve()
        if not path.is_file():
            fail(f"missing artifact: {path}")
        match = re.search(r"(?m)^VERDICT\s*:\s*([A-Z-]+)", path.read_text(encoding="utf-8"))
        if not match or match.group(1) not in VALID_VERDICTS:
            fail(f"missing valid VERDICT: in {path.name}")
        verdicts[path.name] = match.group(1)
    if len(verdicts) < 2:
        fail("need at least 2 Round-1 artifacts to check buckets")
    print(json.dumps({
        "buckets_match": len(set(verdicts.values())) == 1,
        "verdicts": verdicts,
        "degraded": len(verdicts) < 3,
    }))


def cmd_finalize(args: argparse.Namespace) -> None:
    council_dir = Path(args.council_dir).resolve()
    state = load_state(council_dir)
    log_path = Path(args.log).expanduser().resolve()
    if not log_path.is_file() or log_path.stat().st_size == 0:
        fail(f"decision log missing or empty: {log_path}")
    if state.get("repo_root") and is_inside(log_path, Path(state["repo_root"])):
        fail(f"decision log must be outside inspected repo {state['repo_root']}")
    text = log_path.read_text(encoding="utf-8")
    required = [
        ("Council verdict:", r"(?i)council verdict\s*:"),
        ("Per-seat trail", r"(?i)per-seat trail"),
        ("Round-0 Q&A", r"(?i)round[- ]?0"),
        ("Convergence round / wall time", r"(?i)(?:converg|wall time|elapsed)"),
    ]
    missing = [label for label, pat in required if not re.search(pat, text)]
    if missing:
        fail("decision log missing required fields: " + ", ".join(missing))

    cleaned = False
    if args.cleanup:
        shutil.rmtree(council_dir)
        cleaned = True
    print(json.dumps({"ok": True, "log": str(log_path), "cleaned": cleaned}))


def main() -> None:
    parser = argparse.ArgumentParser(description="Deterministic helper for council runs.")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_start = sub.add_parser("start")
    p_start.add_argument("slug")
    p_start.add_argument("--workspace", required=True)
    p_start.add_argument("--run-id")
    p_start.add_argument("--log-path")
    p_start.add_argument("--prior-dir")
    p_start.set_defaults(func=cmd_start)

    p_rs = sub.add_parser("round-start")
    p_rs.add_argument("council_dir")
    p_rs.add_argument("round", type=int)
    p_rs.set_defaults(func=cmd_round_start)

    p_lint = sub.add_parser("lint")
    p_lint.add_argument("council_dir")
    p_lint.add_argument("round", type=int)
    p_lint.add_argument("artifact")
    p_lint.add_argument("--role", choices=sorted(ROLE_METHOD.keys()), required=True)
    p_lint.add_argument("--pinned", action="append", default=[])
    p_lint.set_defaults(func=cmd_lint)

    p_cb = sub.add_parser("check-buckets")
    p_cb.add_argument("council_dir")
    p_cb.add_argument("artifacts", nargs="+")
    p_cb.set_defaults(func=cmd_check_buckets)

    p_fin = sub.add_parser("finalize")
    p_fin.add_argument("council_dir")
    p_fin.add_argument("--log", required=True)
    p_fin.add_argument("--cleanup", action="store_true")
    p_fin.set_defaults(func=cmd_finalize)

    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
