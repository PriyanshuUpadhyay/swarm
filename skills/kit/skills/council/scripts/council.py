#!/usr/bin/env python3
"""Deterministic helpers for the council workflow (stdlib-only, python3 -I).

The chair owns brief writing, question filtering, convergence judgment, and synthesis;
this script owns 0700 scratch lifecycle, prior-log lookup, 3-round cap + timing,
Round-1 schema linting, Round-2/3 citation verification, and external log gating.
"""
from __future__ import annotations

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

MAX_ROUND = 3
VALID_ROUNDS = tuple(range(0, MAX_ROUND + 1))
MAX_TOP_REASONS = 3
PRIOR_LOG_CAP = 20
MIN_TOKEN_LEN = 3
ROLE_METHOD = {
    "council.claude": "first-principles",
    "council.gpt": "evidence-check",
    "council.gemini": "none",
}
VALID_VERDICTS = ("GO", "GO-WITH-CHANGES", "NO-GO")
VERDICT_RE = re.compile(
    r"(?m)^VERDICT\s*:\s*(" + "|".join(sorted(VALID_VERDICTS, key=len, reverse=True)) + r")\s*$"
)
BULLET_RE = re.compile(r"^\s*(?:[-*]|\d+[.)])\s+\S")

URL_RE = re.compile(r"https?://\S+")
RUN_ID_RE = re.compile(r"^[A-Za-z0-9._-]+$")
CTRL_RE = re.compile(r"[\x00-\x1f\x7f-\x9f]+")
MARKERS = ("CONCEDED", "REFUTED")
MARKER_PAT = "|".join(MARKERS)
HEADING_RE = re.compile(
    rf"^\s*(?:#+\s*(?:{MARKER_PAT})\b.*|(?:\*\*)?(?:{MARKER_PAT}):?(?:\*\*)?:?\s*)$",
    re.IGNORECASE,
)
MARKER_RE = re.compile(rf"\b(?:{MARKER_PAT})\b", re.IGNORECASE)
FILE_LINE_RE = re.compile(
    r"(?<![A-Za-z0-9._~/-])"
    r"(/?(?=[A-Za-z0-9._~/-]*[A-Za-z])(?:[A-Za-z0-9._~-]+/)*[A-Za-z0-9._~-]+)"
    r":(\d+)(?:-(\d+))?"
)


def err(message: str) -> SystemExit:
    return SystemExit(f"council: {CTRL_RE.sub(' ', message).strip()}")


def validate_id(value: str, label: str) -> None:
    if value in (".", "..") or not RUN_ID_RE.fullmatch(value):
        raise err(f"invalid {label} (use letters, digits, ., _, - only): {value}")


def councils_base() -> Path:
    return (Path(tempfile.gettempdir()) / "councils").resolve()


def repo_root_of(workspace: Path) -> Path | None:
    proc = subprocess.run(
        ["git", "-C", str(workspace), "rev-parse", "--show-toplevel"],
        env=dict(os.environ, LC_ALL="C"),
        capture_output=True, text=True, check=False,
    )
    if proc.returncode == 0:
        return Path(proc.stdout.strip()).resolve()

    if "not a git repository" in proc.stderr.lower():
        return None
    raise err(f"git rev-parse failed in {workspace}: {proc.stderr.strip()}")


def load_state(council_dir: Path) -> dict:
    path = council_dir / "state.json"
    if not path.is_file():
        raise err(f"missing state.json in {council_dir}")
    try:
        data = json.loads(path.read_text(encoding="utf-8"))
    except json.JSONDecodeError as exc:
        raise err(f"corrupt state.json in {council_dir}: {exc.msg}") from exc
    if not isinstance(data, dict) or "workspace" not in data or not isinstance(data.get("rounds"), dict):
        raise err(f"invalid state.json schema in {council_dir}")
    return data


def save_state(council_dir: Path, state: dict) -> None:
    fd, tmp = tempfile.mkstemp(dir=council_dir, prefix=".state.", suffix=".tmp")
    tmp_path = Path(tmp)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(json.dumps(state, indent=2) + "\n")
        os.replace(tmp_path, council_dir / "state.json")
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise


def parse_verdict(text: str) -> str | None:
    match = VERDICT_RE.search(text)
    return match.group(1) if match else None


def cmd_start(args: argparse.Namespace) -> None:
    workspace = Path(args.workspace).resolve()
    if not workspace.is_dir():
        raise err(f"workspace does not exist: {workspace}")

    validate_id(args.slug, "slug")
    run_id = args.run_id or f"{args.slug}-{int(time.time())}"
    validate_id(run_id, "--run-id")

    repo_root = repo_root_of(workspace)
    log_path = Path(args.log_path).expanduser().resolve() if args.log_path else None
    if log_path and repo_root and log_path.is_relative_to(repo_root):
        raise err(f"decision log path must be outside inspected repo {repo_root}: {log_path}")

    base = councils_base()
    base.mkdir(mode=0o700, parents=True, exist_ok=True)
    if hasattr(os, "geteuid") and base.stat().st_uid != os.geteuid():
        raise err(f"councils base directory is not owned by current user: {base}")

    council_dir = (base / run_id).resolve()
    if not council_dir.is_relative_to(base) or council_dir == base:
        raise err(f"run-id escapes councils dir: {run_id}")

    council_dir.mkdir(mode=0o700, exist_ok=True)
    os.chmod(council_dir, 0o700)

    transcript = council_dir / "transcript.md"
    if not transcript.exists():
        transcript.write_text(f"# Council transcript: {args.slug}\n\n", encoding="utf-8")

    prior_matches: list[str] = []
    prior_truncated = False
    if args.prior_dir:
        prior_dir = Path(args.prior_dir).expanduser()
        if not prior_dir.is_dir():
            raise err(f"prior-dir does not exist: {prior_dir}")
        tokens = [t.lower() for t in re.split(r"[-_]+", args.slug) if len(t) >= MIN_TOKEN_LEN]
        for md in sorted(prior_dir.glob("*.md"), reverse=True):
            low = md.name.lower()
            if args.slug.lower() in low or (tokens and all(t in low for t in tokens)):
                if len(prior_matches) >= PRIOR_LOG_CAP:
                    prior_truncated = True
                    break
                prior_matches.append(str(md))

    prior_state = load_state(council_dir) if (council_dir / "state.json").is_file() else {}
    state = {
        "workspace": str(workspace),
        "repo_root": str(repo_root) if repo_root else None,
        "rounds": prior_state.get("rounds", {}),
    }
    save_state(council_dir, state)

    print(json.dumps({
        "council_dir": str(council_dir),
        "transcript": str(transcript),
        "prior_logs": prior_matches,
        "prior_truncated": prior_truncated,
    }))


def cmd_round_start(args: argparse.Namespace) -> None:
    council_dir = Path(args.council_dir).resolve()
    state = load_state(council_dir)
    key = str(args.round)
    state["rounds"].setdefault(key, {})["started_at"] = time.time()
    save_state(council_dir, state)
    print(json.dumps({"round": args.round, "started_at": state["rounds"][key]["started_at"]}))


def check_citation(raw_path: str, start: int, end: int | None, roots: list[Path]) -> str | None:
    candidates: list[Path] = []
    escaped = False
    expanded = Path(os.path.expanduser(raw_path))

    if expanded.is_absolute():
        resolved = expanded.resolve()
        if any(resolved == r or (r.is_dir() and resolved.is_relative_to(r)) for r in roots):
            candidates.append(resolved)
        else:
            escaped = True

    else:
        for root in roots:
            if root.is_file() and (root.name == raw_path or root.as_posix().endswith("/" + raw_path)):
                candidates.append(root)
            elif root.is_dir():
                cand = (root / raw_path).resolve()
                if cand.is_relative_to(root):
                    candidates.append(cand)
                else:
                    escaped = True

    oob_reason: str | None = None
    for cand in candidates:
        if cand.is_file():
            with cand.open("r", encoding="utf-8", errors="replace") as fh:
                line_count = sum(1 for _ in fh)
            last = end if end is not None else start
            if 1 <= start <= last <= line_count:
                return None
            oob_reason = oob_reason or f"{raw_path}:{start} out of bounds (file has {line_count} lines)"

    if oob_reason:
        return oob_reason
    if escaped:
        return f"{raw_path}:{start} outside pinned roots"
    return f"{raw_path}:{start} file not found"


def lint_round01(text: str, role: str, allow_questions_only: bool) -> list[str]:
    if allow_questions_only and not re.search(r"(?m)^VERDICT\s*:", text):
        return [] if "?" in text else ["missing VERDICT: and contains no clarifying question"]

    errors: list[str] = []
    role_match = re.search(r"(?m)^ROLE\s*:\s*(\S+)", text)
    expected = ROLE_METHOD[role]
    if not role_match:
        errors.append("missing ROLE: line")
    elif role_match.group(1).lower() != expected:
        errors.append(f"ROLE '{role_match.group(1)}' does not match '{expected}' for {role}")

    if parse_verdict(text) is None:
        errors.append(f"VERDICT must be one of: {', '.join(VALID_VERDICTS)}")

    reasons_block = re.search(r"(?ms)^TOP REASONS\s*:(.*?)(?:^BIGGEST RISK\b|\Z)", text)
    if not reasons_block:
        errors.append("missing TOP REASONS: section")
    else:
        items = [ln for ln in reasons_block.group(1).splitlines() if BULLET_RE.match(ln)]
        if not (1 <= len(items) <= MAX_TOP_REASONS):
            errors.append(f"TOP REASONS must have 1 to {MAX_TOP_REASONS} items (found {len(items)})")

    if not re.search(r"(?m)^BIGGEST RISK\b", text):
        errors.append("missing BIGGEST RISK")
    if not re.search(r"(?m)^WHAT WOULD CHANGE YOUR MIND\b", text):
        errors.append("missing WHAT WOULD CHANGE YOUR MIND")
    return errors


def line_citation_error(lineno: int, line: str, roots: list[Path]) -> str | None:
    if URL_RE.search(line):
        return None

    cites = list(FILE_LINE_RE.finditer(line))
    if not cites:
        return f"line {lineno}: CONCEDED/REFUTED lacks file:line or URL citation"

    reasons: list[str] = []
    for match in cites:
        start = int(match.group(2))
        end = int(match.group(3)) if match.group(3) else None
        reason = check_citation(match.group(1), start, end, roots)
        if reason is None:
            return None
        reasons.append(reason)

    return f"line {lineno}: invalid citation ({'; '.join(reasons)})"


def lint_cross_exam(text: str, roots: list[Path]) -> list[str]:
    if not text.strip():
        return ["cross-examination artifact is empty"]

    errors: list[str] = []
    in_section = False

    for lineno, line in enumerate(text.splitlines(), 1):
        stripped = line.strip()
        if HEADING_RE.match(line):
            in_section = True
            continue
        if in_section and stripped and (
            stripped.startswith("#")
            or stripped.startswith("**")
            or re.match(r"^[A-Z][A-Z _-]+:", stripped)
        ):
            in_section = False

        if (in_section and BULLET_RE.match(line)) or MARKER_RE.search(line):
            bad = line_citation_error(lineno, line, roots)
            if bad:
                errors.append(bad)

    return errors


def cmd_lint(args: argparse.Namespace) -> None:
    council_dir = Path(args.council_dir).resolve()
    state = load_state(council_dir)
    artifact = Path(args.artifact).resolve()
    if not artifact.is_file():
        raise err(f"artifact not found: {artifact}")

    text = artifact.read_text(encoding="utf-8", errors="replace")
    roots = [Path(state["workspace"]).resolve(), *(Path(p).expanduser().resolve() for p in args.pinned)]
    errors = (
        lint_round01(text, args.role, allow_questions_only=(args.round == 0))
        if args.round in (0, 1)
        else lint_cross_exam(text, roots)
    )
    if errors:
        raise err("; ".join(errors))

    key = str(args.round)
    rinfo = state["rounds"].get(key, {})
    elapsed = round(time.time() - rinfo["started_at"], 1) if "started_at" in rinfo else None
    print(json.dumps({"ok": True, "artifact": artifact.name, "round": args.round, "elapsed_s": elapsed}))


def cmd_check_buckets(args: argparse.Namespace) -> None:
    council_dir = Path(args.council_dir).resolve()
    if not (council_dir / "state.json").is_file():
        raise err(f"missing state.json in {council_dir}")

    verdicts: dict[str, str] = {}
    for raw in args.artifacts:
        path = Path(raw).resolve()
        if not path.is_file():
            raise err(f"missing artifact: {path}")
        verdict = parse_verdict(path.read_text(encoding="utf-8", errors="replace"))
        if verdict is None:
            raise err(f"missing valid VERDICT: in {path}")
        verdicts[str(path)] = verdict

    if not (2 <= len(verdicts) <= len(ROLE_METHOD)):
        raise err(f"need 2 to {len(ROLE_METHOD)} distinct Round-1 artifacts to check buckets (got {len(verdicts)})")

    print(json.dumps({
        "buckets_match": len(set(verdicts.values())) == 1,
        "verdicts": verdicts,
        "degraded": len(verdicts) < len(ROLE_METHOD),
    }))


def cmd_finalize(args: argparse.Namespace) -> None:
    council_dir = Path(args.council_dir).resolve()
    state = load_state(council_dir)
    log_path = Path(args.log).expanduser().resolve()

    if not log_path.is_file() or log_path.stat().st_size == 0:
        raise err(f"decision log missing or empty: {log_path}")
    if log_path.is_relative_to(council_dir):
        raise err(f"decision log must not live inside council scratch dir {council_dir}")
    if state.get("repo_root") and log_path.is_relative_to(Path(state["repo_root"]).resolve()):
        raise err(f"decision log must be outside inspected repo {state['repo_root']}")

    text = log_path.read_text(encoding="utf-8", errors="replace")
    required = (
        ("Council verdict:", r"(?i)council verdict\s*:"),
        ("Per-seat trail", r"(?i)per-seat trail"),
        ("Round-0 Q&A", r"(?i)round[- ]?0"),
        ("Convergence round / wall time", r"(?i)(?:converg|wall time|elapsed)"),
    )
    missing = [label for label, pat in required if not re.search(pat, text)]
    if missing:
        raise err("decision log missing required fields: " + ", ".join(missing))

    if args.cleanup:
        base = councils_base()
        if not council_dir.is_relative_to(base) or council_dir == base:
            raise err(f"refusing --cleanup outside councils base {base}: {council_dir}")
        shutil.rmtree(council_dir)

    print(json.dumps({"ok": True, "log": str(log_path), "cleaned": bool(args.cleanup)}))


def main() -> None:
    parser = argparse.ArgumentParser(description="Deterministic helper for council runs.")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_start = sub.add_parser("start", help="Create 0700 council scratch dir and search prior logs.")
    p_start.add_argument("slug", help="Short topic slug (alphanumeric, ., _, -).")
    p_start.add_argument("--workspace", required=True, help="Inspected workspace path.")
    p_start.add_argument("--run-id", help="Explicit run id (alphanumeric, ., _, -).")
    p_start.add_argument("--log-path", help="External decision log path to validate.")
    p_start.add_argument("--prior-dir", help="Optional folder of prior council logs to search.")
    p_start.set_defaults(func=cmd_start)

    p_rs = sub.add_parser("round-start", help=f"Enforce round cap (0..{MAX_ROUND}) and record start timestamp.")
    p_rs.add_argument("council_dir", help="Council scratch directory.")
    p_rs.add_argument("round", type=int, choices=VALID_ROUNDS, help=f"Round number (0..{MAX_ROUND}).")
    p_rs.set_defaults(func=cmd_round_start)

    p_lint = sub.add_parser("lint", help="Lint a seat artifact for Round 0/1 schema or Round 2/3 citations.")
    p_lint.add_argument("council_dir", help="Council scratch directory.")
    p_lint.add_argument("round", type=int, choices=VALID_ROUNDS, help=f"Round number (0..{MAX_ROUND}).")
    p_lint.add_argument("artifact", help="Path to the seat artifact markdown file.")
    p_lint.add_argument("--role", choices=sorted(ROLE_METHOD), required=True, help="Council seat role.")
    p_lint.add_argument("--pinned", action="append", default=[], help="Extra pinned file or dir root.")
    p_lint.set_defaults(func=cmd_lint)

    p_cb = sub.add_parser("check-buckets", help="Compare Round-1 VERDICT buckets across seats.")
    p_cb.add_argument("council_dir", help="Council scratch directory.")
    p_cb.add_argument("artifacts", nargs="+", help=f"Paths to 2..{len(ROLE_METHOD)} Round-1 seat artifacts.")
    p_cb.set_defaults(func=cmd_check_buckets)

    p_fin = sub.add_parser("finalize", help="Verify external decision log before removing scratch.")
    p_fin.add_argument("council_dir", help="Council scratch directory.")
    p_fin.add_argument("--log", required=True, help="External durable decision log path.")
    p_fin.add_argument("--cleanup", action="store_true", help="Remove council_dir after log passes.")
    p_fin.set_defaults(func=cmd_finalize)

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
