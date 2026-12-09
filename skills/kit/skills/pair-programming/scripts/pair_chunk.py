#!/usr/bin/env python3
"""Deterministic helpers for pair-programming (stdlib-only, python3 -I).

The agent owns Align, behavior planning, and chunk authoring; this script owns
base checks, swarm-guard-compatible task-file scaffolding, normalized single- or
multi-file chunk diffs without scratch-path leaks, git apply + chunk logging, and
under-60-char behavior commit linting.
"""
from __future__ import annotations

import argparse
import datetime as dt
import json
import os
import re
import subprocess
import sys
from pathlib import Path

MAX_SUBJECT_LEN = 59
MAX_BODY_SENTENCES = 2
CHUNK_LINE_BUDGET = 120
COMMIT_CAP = 50
STAT_LINE_CAP = 50
FETCH_TIMEOUT_S = 30
SLUG_RE = re.compile(r"^[A-Za-z0-9._-]+$")
DATE_RE = re.compile(r"^\d{4}-\d{2}-\d{2}$")
CTRL_RE = re.compile(r"[\x00-\x1f\x7f-\x9f]+")
CHUNK_LOG_COLUMNS = ("Chunk", "Intent", "Target", "Outcome")
CHUNK_LOG_HEADING = "## Chunk log"
# Matches the marker defined in pair-programming/SKILL.md and checked by src/guard/walls.rs.
ACTIVE_STATUS_LINE = "Status: active"
REPOSITORY_KEY = "Repository:"


def err(message: str) -> SystemExit:
    return SystemExit(f"pair_chunk: {CTRL_RE.sub(' ', message).strip()}")


def run_git(repo: Path, *args: str, timeout: int | None = None) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True, text=True, check=False, timeout=timeout,
    )


def repo_root(raw: str | None) -> Path:
    base = Path(raw).resolve() if raw else Path.cwd().resolve()
    top = run_git(base, "rev-parse", "--show-toplevel")
    if top.returncode != 0:
        raise err(f"not inside a git repository: {base}")
    return Path(top.stdout.strip()).resolve()


def resolve_upstream(repo: Path, explicit: str | None) -> str:
    if explicit:
        if explicit.startswith("-"):
            raise err(f"upstream ref must not start with '-': {explicit}")
        return explicit

    tracked = run_git(repo, "rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}")
    if tracked.returncode == 0 and tracked.stdout.strip():
        return tracked.stdout.strip()

    origin_head = run_git(repo, "symbolic-ref", "refs/remotes/origin/HEAD")
    if origin_head.returncode == 0:
        ref = origin_head.stdout.strip()
        if ref.startswith("refs/remotes/"):
            return ref[len("refs/remotes/"):]

    for candidate in ("origin/main", "origin/master"):
        if run_git(repo, "rev-parse", "--verify", "--end-of-options", candidate).returncode == 0:
            return candidate
    raise err("could not determine upstream ref; pass --upstream <ref>")


def cmd_base(args: argparse.Namespace) -> None:
    repo = repo_root(args.repo)
    upstream = resolve_upstream(repo, args.upstream)
    fetch_warning = None

    if not args.no_fetch:
        remote = upstream.split("/", 1)[0] if "/" in upstream else "origin"
        try:
            fetched = run_git(repo, "fetch", "--", remote, timeout=FETCH_TIMEOUT_S)
            if fetched.returncode != 0:
                fetch_warning = fetched.stderr.strip() or f"git fetch {remote} failed"
        except subprocess.TimeoutExpired:
            fetch_warning = f"git fetch {remote} timed out after {FETCH_TIMEOUT_S}s"

    short_hash = run_git(repo, "rev-parse", "--short", "--verify", "--end-of-options", upstream)
    if short_hash.returncode != 0:
        raise err(f"cannot resolve upstream ref '{upstream}'")

    count_proc = run_git(repo, "rev-list", "--count", f"HEAD..{upstream}")
    if count_proc.returncode != 0:
        raise err(f"git rev-list failed for HEAD..{upstream}: {count_proc.stderr.strip()}")
    behind = int(count_proc.stdout.strip())

    log_lines: list[str] = []
    stat = ""
    stat_truncated = False
    if behind > 0:
        log_proc = run_git(repo, "log", f"-n{COMMIT_CAP}", "--oneline", f"HEAD..{upstream}")
        if log_proc.returncode != 0:
            raise err(f"git log failed: {log_proc.stderr.strip()}")
        log_lines = log_proc.stdout.splitlines()

        stat_proc = run_git(repo, "diff", "--stat", f"HEAD...{upstream}")
        if stat_proc.returncode != 0:
            raise err(f"git diff --stat failed: {stat_proc.stderr.strip()}")
        stat_lines = stat_proc.stdout.strip().splitlines()
        if len(stat_lines) > STAT_LINE_CAP:
            stat_truncated = True
            stat = "\n".join(stat_lines[:STAT_LINE_CAP - 1] + [stat_lines[-1]])
        else:
            stat = "\n".join(stat_lines)

    print(json.dumps({
        "upstream": upstream,
        "hash": short_hash.stdout.strip(),
        "behind": behind,
        "commits_truncated": behind > COMMIT_CAP,
        "stat_truncated": stat_truncated,
        "fetch_warning": fetch_warning,
        "commits": log_lines,
        "stat": stat,
    }))


def read_task_repo(task_file: Path) -> Path:
    if not task_file.is_file():
        raise err(f"task file not found: {task_file}")

    for line in task_file.read_text(encoding="utf-8").splitlines():
        if line.startswith(REPOSITORY_KEY):
            raw = line[len(REPOSITORY_KEY):].strip()
            if not raw:
                raise err(f"empty {REPOSITORY_KEY} line in {task_file}")
            return Path(raw).resolve()
    return repo_root(str(task_file.parent))


def task_is_active(task_file: Path) -> bool:
    return any(
        line.strip() == ACTIVE_STATUS_LINE
        for line in task_file.read_text(encoding="utf-8").splitlines()
    )


def format_table_row(values: tuple[str, ...]) -> str:
    cleaned = [re.sub(r"[\r\n]+", " ", v).replace("|", "/").strip() for v in values]
    return "| " + " | ".join(cleaned) + " |\n"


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


def cmd_init(args: argparse.Namespace) -> None:
    if args.slug in (".", "..") or not SLUG_RE.fullmatch(args.slug):
        raise err(f"invalid slug (use letters, digits, ., _, - only): {args.slug}")
    date_str = validate_date(args.date)

    repo = repo_root(args.repo)
    common = run_git(repo, "rev-parse", "--git-common-dir")
    if common.returncode == 0:
        cdir = Path(common.stdout.strip())
        exclude = (cdir if cdir.is_absolute() else (repo / cdir).resolve()) / "info" / "exclude"
        exclude.parent.mkdir(parents=True, exist_ok=True)
        raw = exclude.read_text(encoding="utf-8", errors="replace") if exclude.exists() else ""
        if "/tmp/" not in [ln.strip() for ln in raw.splitlines()]:
            with exclude.open("a", encoding="utf-8") as fh:
                fh.write(("\n" if raw and not raw.endswith("\n") else "") + "/tmp/\n")

    pair_dir = repo / "tmp" / "pair"
    pair_dir.mkdir(parents=True, exist_ok=True)
    for existing in sorted(pair_dir.glob("*.md")):
        if task_is_active(existing):
            raise err(f"another pair task is already {ACTIVE_STATUS_LINE}: {existing}")

    task_file = pair_dir / f"{date_str}-{args.slug}.md"
    if task_file.exists():
        raise err(f"task file already exists: {task_file}")

    header_row = format_table_row(CHUNK_LOG_COLUMNS)
    sep_row = "|" + "---|" * len(CHUNK_LOG_COLUMNS) + "\n"
    content = (
        f"# Pair: {args.slug}\n\n"
        f"{REPOSITORY_KEY} {repo}\n"
        f"{ACTIVE_STATUS_LINE}\n"
        f"Base: {args.base or 'pending'}\n"
        f"Baseline: pending\n\n"
        f"## Playback\n\n## Align\n\n## Behaviors\n\n{CHUNK_LOG_HEADING}\n\n"
        f"{header_row}{sep_row}"
    )
    task_file.write_text(content, encoding="utf-8")
    print(json.dumps({"task_file": str(task_file), "repository": str(repo)}))


def build_file_diff(repo: Path, scratch_root: Path, rel_str: str) -> tuple[bytes, int, int]:
    rel = Path(rel_str)
    if rel.is_absolute() or ".." in rel.parts:
        raise err(f"file path must be repo-relative: {rel_str}")

    proposed = scratch_root / rel
    if not proposed.is_file():
        raise err(f"proposed scratch copy missing: {proposed}")

    target = repo / rel
    is_new = not target.is_file()
    rel_posix = rel.as_posix()
    rel_bytes = rel_posix.encode("utf-8")
    if is_new and proposed.stat().st_size == 0:
        header = (
            b"diff --git a/" + rel_bytes + b" b/" + rel_bytes + b"\n"
            b"new file mode 100644\nindex 0000000..e69de29\n"
        )
        return header, 0, 0

    old_arg = "/dev/null" if is_new else str(target)
    proc = subprocess.run(
        ["git", "-C", str(repo), "diff", "--no-index", "--no-ext-diff", "--no-color", "--", old_arg, str(proposed)],
        capture_output=True, check=False,
    )
    if proc.returncode == 0:
        return b"", 0, 0
    if proc.returncode != 1:
        raise err(f"git diff --no-index failed: {proc.stderr.decode('utf-8', errors='replace').strip()}")

    out_lines: list[bytes] = []
    added = 0
    removed = 0
    in_hunk = False

    for line in proc.stdout.splitlines(keepends=True):
        if not in_hunk and line.startswith(b"@@ "):
            in_hunk = True
            out_lines.append(line)
            continue

        if not in_hunk:
            if line.startswith(b"Binary files "):
                raise err(f"binary file differs (apply binary changes outside text chunk diff): {rel_posix}")
            if line.startswith(b"diff --git "):
                out_lines.append(b"diff --git a/" + rel_bytes + b" b/" + rel_bytes + b"\n")
            elif line.startswith(b"--- "):
                out_lines.append(b"--- /dev/null\n" if is_new else b"--- a/" + rel_bytes + b"\n")
            elif line.startswith(b"+++ "):
                out_lines.append(b"+++ b/" + rel_bytes + b"\n")
            elif not is_new and (line.startswith(b"old mode ") or line.startswith(b"new mode ")):
                continue
            else:
                out_lines.append(line)
            continue

        out_lines.append(line)
        if line.startswith(b"+"):
            added += 1
        elif line.startswith(b"-"):
            removed += 1

    if not in_hunk:
        return b"", 0, 0
    return b"".join(out_lines), added, removed


def cmd_diff(args: argparse.Namespace) -> None:
    task_file = Path(args.task_file).resolve()
    repo = read_task_repo(task_file)
    if not task_is_active(task_file):
        raise err(f"task is not {ACTIVE_STATUS_LINE}: {task_file}")

    scratch = Path(args.scratch).resolve()
    parts: list[bytes] = []
    changed_files: list[str] = []
    total_added = 0
    total_removed = 0

    for rel in args.file:
        chunk_bytes, added, removed = build_file_diff(repo, scratch, rel)
        if chunk_bytes:
            parts.append(chunk_bytes)
            changed_files.append(rel)
            total_added += added
            total_removed += removed

    if not parts:
        raise err("empty diff: proposed files match the working tree")

    diff_path = scratch / f"chunk-{args.chunk_n}.diff"
    diff_path.write_bytes(b"".join(parts))

    check = run_git(repo, "apply", "--check", str(diff_path))
    if check.returncode != 0:
        raise err(f"git apply --check failed: {check.stderr.strip()}")

    print(json.dumps({
        "diff_path": str(diff_path),
        "files": changed_files,
        "added": total_added,
        "removed": total_removed,
        "over_budget": (total_added + total_removed) > CHUNK_LINE_BUDGET,
    }))


def append_chunk_row(task_file: Path, row: str) -> None:
    raw = task_file.read_text(encoding="utf-8")
    lines = raw.splitlines(keepends=True)
    log_idx = next((i for i, ln in enumerate(lines) if ln.strip() == CHUNK_LOG_HEADING), None)

    if log_idx is not None:
        insert_at = log_idx + 1
        while insert_at < len(lines) and not lines[insert_at].strip():
            insert_at += 1
        while insert_at < len(lines) and lines[insert_at].lstrip().startswith("|"):
            insert_at += 1
        if not lines[insert_at - 1].endswith("\n"):
            lines[insert_at - 1] += "\n"
        lines.insert(insert_at, row)
        task_file.write_text("".join(lines), encoding="utf-8")
        return

    prefix = "\n" if raw and not raw.endswith("\n") else ""
    with task_file.open("a", encoding="utf-8") as fh:
        fh.write(prefix + row)


def cmd_apply(args: argparse.Namespace) -> None:
    task_file = Path(args.task_file).resolve()
    repo = read_task_repo(task_file)
    if not task_is_active(task_file):
        raise err(f"task is not {ACTIVE_STATUS_LINE}: {task_file}")

    diff_path = Path(args.diff).resolve()
    if not diff_path.is_file():
        raise err(f"diff file not found: {diff_path}")

    applied = run_git(repo, "apply", str(diff_path))
    if applied.returncode != 0:
        raise err(f"git apply failed: {applied.stderr.strip()}")

    row = format_table_row((f"chunk-{args.chunk_n}", args.intent, args.target, "approved"))
    append_chunk_row(task_file, row)
    print(json.dumps({"applied": f"chunk-{args.chunk_n}", "diff": str(diff_path)}))


def count_sentences(text: str) -> int:
    total = 0
    for line in text.strip().splitlines():
        line = line.strip()
        if not line:
            continue
        parts = [p.strip() for p in re.split(r"[.!?]+(?:\s+|$)", line) if p.strip()]
        total += max(len(parts), 1)
    return total


def cmd_commit(args: argparse.Namespace) -> None:
    task_file = Path(args.task_file).resolve()
    repo = read_task_repo(task_file)
    subject = args.subject.strip()

    if not subject or "\n" in subject:
        raise err("commit subject must be a single non-empty line")
    if len(subject) > MAX_SUBJECT_LEN:
        raise err(f"commit subject is {len(subject)} chars (must be under {MAX_SUBJECT_LEN + 1})")

    body = (args.body or "").strip()
    if body and count_sentences(body) > MAX_BODY_SENTENCES:
        raise err(f"commit body has {count_sentences(body)} sentences (max {MAX_BODY_SENTENCES})")

    add = run_git(repo, "add", "--", *args.file)
    if add.returncode != 0:
        raise err(f"git add failed: {add.stderr.strip()}")

    cmd = ["commit", "-m", subject]
    if body:
        cmd.extend(["-m", body])
    cmd.extend(["--", *args.file])

    res = run_git(repo, *cmd)
    if res.returncode != 0:
        raise err(f"git commit failed: {res.stderr.strip() or res.stdout.strip()}")

    short = run_git(repo, "rev-parse", "--short", "HEAD").stdout.strip()
    print(json.dumps({"commit": short, "subject": subject}))


def main() -> None:
    parser = argparse.ArgumentParser(description="Deterministic helper for pair-programming chunks.")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_base = sub.add_parser("base", help="Fetch upstream and report how many commits HEAD is behind.")
    p_base.add_argument("--repo", help="Repository path (default: cwd).")
    p_base.add_argument("--upstream", help="Explicit upstream ref (default: tracked or origin/HEAD).")
    p_base.add_argument("--no-fetch", action="store_true", help="Skip git fetch before comparing.")
    p_base.set_defaults(func=cmd_base)

    p_init = sub.add_parser("init", help="Create tmp/pair/<date>-<slug>.md with Status: active.")
    p_init.add_argument("slug", help="Task slug (alphanumeric, ., _, -).")
    p_init.add_argument("--repo", help="Repository path (default: cwd).")
    p_init.add_argument("--date", help="Override YYYY-MM-DD date prefix.")
    p_init.add_argument("--base", help="Base summary line from base check.")
    p_init.set_defaults(func=cmd_init)

    p_diff = sub.add_parser("diff", help="Build a normalized unified diff from scratch copies.")
    p_diff.add_argument("task_file", help="Active tmp/pair/*.md task file.")
    p_diff.add_argument("chunk_n", type=int, help="Chunk number.")
    p_diff.add_argument("--scratch", required=True, help="Scratch dir mirroring repo-relative file paths.")
    p_diff.add_argument("--file", action="append", required=True, help="Repo-relative path to diff.")
    p_diff.set_defaults(func=cmd_diff)

    p_app = sub.add_parser("apply", help="Apply an approved chunk diff and append to Chunk log.")
    p_app.add_argument("task_file", help="Active tmp/pair/*.md task file.")
    p_app.add_argument("chunk_n", type=int, help="Chunk number.")
    p_app.add_argument("--diff", required=True, help="Path to chunk-<N>.diff.")
    p_app.add_argument("--intent", required=True, help="One-line chunk intent.")
    p_app.add_argument("--target", required=True, help="Target file:line.")
    p_app.set_defaults(func=cmd_apply)

    p_com = sub.add_parser("commit", help="Lint commit message and commit only the named --file paths.")
    p_com.add_argument("task_file", help="Active tmp/pair/*.md task file.")
    p_com.add_argument("--subject", required=True, help=f"Imperative subject under {MAX_SUBJECT_LEN + 1} chars.")
    p_com.add_argument("--body", help=f"Optional body (at most {MAX_BODY_SENTENCES} sentences).")
    p_com.add_argument("--file", action="append", required=True, help="Repo-relative path to commit.")
    p_com.set_defaults(func=cmd_commit)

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
