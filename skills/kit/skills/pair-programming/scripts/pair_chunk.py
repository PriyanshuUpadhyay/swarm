#!/usr/bin/env python3
"""Deterministic helpers for pair-programming (stdlib-only, python3 -I).

The agent owns Align, behavior planning, and chunk authoring; this script owns
base checks, swarm-guard-compatible task-file scaffolding, normalized single- or
multi-file chunk diffs without scratch-path leaks, git apply + chunk logging, and
<=60-char behavior commit linting.
"""
import argparse
import datetime as dt
import difflib
import json
import re
import subprocess
import sys
from pathlib import Path


def fail(message: str) -> None:
    print(f"pair_chunk: {message}", file=sys.stderr)
    raise SystemExit(1)


def git(repo: Path, *args: str) -> subprocess.CompletedProcess[str]:
    return subprocess.run(
        ["git", "-C", str(repo), *args],
        capture_output=True,
        text=True,
        check=False,
    )


def repo_root(raw: str | None) -> Path:
    base = Path(raw).resolve() if raw else Path.cwd().resolve()
    top = git(base, "rev-parse", "--show-toplevel")
    if top.returncode != 0:
        fail(f"not inside a git repository: {base}")
    return Path(top.stdout.strip()).resolve()


def ensure_tmp_excluded(repo: Path) -> None:
    common = git(repo, "rev-parse", "--git-common-dir")
    if common.returncode != 0:
        return
    common_dir = Path(common.stdout.strip())
    if not common_dir.is_absolute():
        common_dir = (repo / common_dir).resolve()
    exclude = common_dir / "info" / "exclude"
    exclude.parent.mkdir(parents=True, exist_ok=True)
    lines = exclude.read_text(encoding="utf-8").splitlines() if exclude.exists() else []
    if "/tmp/" not in [line.strip() for line in lines]:
        with exclude.open("a", encoding="utf-8") as fh:
            if lines and lines[-1] != "":
                fh.write("\n")
            fh.write("/tmp/\n")


def resolve_upstream(repo: Path, explicit: str | None) -> str:
    if explicit:
        return explicit
    tracked = git(repo, "rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}")
    if tracked.returncode == 0 and tracked.stdout.strip():
        return tracked.stdout.strip()
    origin_head = git(repo, "symbolic-ref", "refs/remotes/origin/HEAD")
    if origin_head.returncode == 0:
        ref = origin_head.stdout.strip()
        if ref.startswith("refs/remotes/"):
            return ref[len("refs/remotes/"):]
    for candidate in ("origin/main", "origin/master"):
        if git(repo, "rev-parse", "--verify", candidate).returncode == 0:
            return candidate
    fail("could not determine upstream ref; pass --upstream <ref>")


def cmd_base(args: argparse.Namespace) -> None:
    repo = repo_root(args.repo)
    upstream = resolve_upstream(repo, args.upstream)
    fetch_warning = None
    if not args.no_fetch:
        remote = upstream.split("/", 1)[0] if "/" in upstream else "origin"
        fetched = git(repo, "fetch", remote)
        if fetched.returncode != 0:
            fetch_warning = fetched.stderr.strip() or f"git fetch {remote} failed"

    short_hash = git(repo, "rev-parse", "--short", upstream)
    if short_hash.returncode != 0:
        fail(f"cannot resolve upstream ref '{upstream}'")
    count_proc = git(repo, "rev-list", "--count", f"HEAD..{upstream}")
    behind = int(count_proc.stdout.strip() or "0")
    log_lines = []
    stat = ""
    if behind > 0:
        log_lines = git(repo, "log", "--oneline", f"HEAD..{upstream}").stdout.splitlines()
        stat = git(repo, "diff", "--stat", f"HEAD...{upstream}").stdout.strip()

    print(json.dumps({
        "upstream": upstream,
        "hash": short_hash.stdout.strip(),
        "behind": behind,
        "fetch_warning": fetch_warning,
        "commits": log_lines,
        "stat": stat,
    }))


def read_task_repo(task_file: Path) -> Path:
    if not task_file.is_file():
        fail(f"task file not found: {task_file}")
    for line in task_file.read_text(encoding="utf-8").splitlines():
        if line.startswith("Repository:"):
            return Path(line.split(":", 1)[1].strip()).resolve()
    return repo_root(str(task_file.parent))


def task_is_active(task_file: Path) -> bool:
    return any(
        line.strip() == "Status: active"
        for line in task_file.read_text(encoding="utf-8").splitlines()
    )


def cmd_init(args: argparse.Namespace) -> None:
    repo = repo_root(args.repo)
    ensure_tmp_excluded(repo)
    pair_dir = repo / "tmp" / "pair"
    pair_dir.mkdir(parents=True, exist_ok=True)
    for existing in sorted(pair_dir.glob("*.md")):
        if task_is_active(existing):
            fail(f"another pair task is already Status: active: {existing}")
    date_str = args.date or dt.date.today().isoformat()
    task_file = pair_dir / f"{date_str}-{args.slug}.md"
    if task_file.exists():
        fail(f"task file already exists: {task_file}")
    base_line = args.base or "pending"
    content = (
        f"# Pair: {args.slug}\n\n"
        f"Repository: {repo}\n"
        f"Status: active\n"
        f"Base: {base_line}\n"
        f"Baseline: pending\n\n"
        f"## Playback\n\n"
        f"## Align\n\n"
        f"## Behaviors\n\n"
        f"## Chunk log\n\n"
        f"| Chunk | Intent | Target | Outcome |\n"
        f"|---|---|---|---|\n"
    )
    task_file.write_text(content, encoding="utf-8")
    print(json.dumps({"task_file": str(task_file), "repository": str(repo)}))


def build_file_diff(repo: Path, scratch_root: Path, rel_str: str) -> tuple[str, int, int]:
    rel = Path(rel_str)
    if rel.is_absolute() or ".." in rel.parts:
        fail(f"file path must be repo-relative: {rel_str}")
    proposed = scratch_root / rel
    if not proposed.is_file():
        fail(f"proposed scratch copy missing: {proposed}")
    target = repo / rel
    new_lines = proposed.read_text(encoding="utf-8").splitlines(keepends=True)
    if target.is_file():
        old_lines = target.read_text(encoding="utf-8").splitlines(keepends=True)
        from_hdr = f"a/{rel.as_posix()}"
    else:
        old_lines = []
        from_hdr = "/dev/null"
    to_hdr = f"b/{rel.as_posix()}"
    # Ensure newline termination so git apply handles EOF cleanly.
    if old_lines and not old_lines[-1].endswith("\n"):
        old_lines[-1] += "\n"
    if new_lines and not new_lines[-1].endswith("\n"):
        new_lines[-1] += "\n"
    diff_lines = list(difflib.unified_diff(old_lines, new_lines, fromfile=from_hdr, tofile=to_hdr, n=3))
    if not diff_lines:
        return "", 0, 0
    header = f"diff --git a/{rel.as_posix()} b/{rel.as_posix()}\n"
    if from_hdr == "/dev/null":
        header += "new file mode 100644\n"
    added = sum(1 for ln in diff_lines if ln.startswith("+") and not ln.startswith("+++"))
    removed = sum(1 for ln in diff_lines if ln.startswith("-") and not ln.startswith("---"))
    return header + "".join(diff_lines), added, removed


def cmd_diff(args: argparse.Namespace) -> None:
    task_file = Path(args.task_file).resolve()
    repo = read_task_repo(task_file)
    if not task_is_active(task_file):
        fail(f"task is not Status: active: {task_file}")
    scratch = Path(args.scratch).resolve()
    parts = []
    total_added = 0
    total_removed = 0
    changed_files = []
    for rel in args.file:
        chunk_text, added, removed = build_file_diff(repo, scratch, rel)
        if chunk_text:
            parts.append(chunk_text)
            total_added += added
            total_removed += removed
            changed_files.append(rel)
    if not parts:
        fail("empty diff: proposed files match the working tree")
    diff_path = scratch / f"chunk-{args.chunk_n}.diff"
    diff_path.write_text("".join(parts), encoding="utf-8")
    check = git(repo, "apply", "--check", str(diff_path))
    if check.returncode != 0:
        fail(f"git apply --check failed: {check.stderr.strip()}")
    print(json.dumps({
        "diff_path": str(diff_path),
        "files": changed_files,
        "added": total_added,
        "removed": total_removed,
        "over_budget": (total_added + total_removed) > 120,
        "show_command": f"cat {diff_path}",
    }))


def cmd_apply(args: argparse.Namespace) -> None:
    task_file = Path(args.task_file).resolve()
    repo = read_task_repo(task_file)
    if not task_is_active(task_file):
        fail(f"task is not Status: active: {task_file}")
    diff_path = Path(args.diff).resolve()
    if not diff_path.is_file():
        fail(f"diff file not found: {diff_path}")
    applied = git(repo, "apply", str(diff_path))
    if applied.returncode != 0:
        fail(f"git apply failed: {applied.stderr.strip()}")
    intent = args.intent.replace("|", "/").strip()
    target = args.target.replace("|", "/").strip()
    row = f"| chunk-{args.chunk_n} | {intent} | {target} | approved |\n"
    with task_file.open("a", encoding="utf-8") as fh:
        fh.write(row)
    print(json.dumps({"applied": f"chunk-{args.chunk_n}", "diff": str(diff_path)}))


def count_sentences(text: str) -> int:
    parts = [p.strip() for p in re.split(r"[.!?]+(?:\s+|$)", text.strip()) if p.strip()]
    return len(parts)


def cmd_commit(args: argparse.Namespace) -> None:
    task_file = Path(args.task_file).resolve()
    repo = read_task_repo(task_file)
    subject = args.subject.strip()
    if not subject or "\n" in subject:
        fail("commit subject must be a single non-empty line")
    if len(subject) > 60:
        fail(f"commit subject is {len(subject)} chars (max 60)")
    body = (args.body or "").strip()
    if body and count_sentences(body) > 2:
        fail(f"commit body has {count_sentences(body)} sentences (max 2)")
    if not args.file:
        fail("pass at least one --file to stage explicitly")

    add = git(repo, "add", "--", *args.file)
    if add.returncode != 0:
        fail(f"git add failed: {add.stderr.strip()}")
    cmd = ["commit", "-m", subject]
    if body:
        cmd.extend(["-m", body])
    res = git(repo, *cmd)
    if res.returncode != 0:
        fail(f"git commit failed: {res.stderr.strip() or res.stdout.strip()}")
    short = git(repo, "rev-parse", "--short", "HEAD").stdout.strip()
    print(json.dumps({"commit": short, "subject": subject}))


def main() -> None:
    parser = argparse.ArgumentParser(description="Deterministic helper for pair-programming chunks.")
    sub = parser.add_subparsers(dest="cmd", required=True)

    p_base = sub.add_parser("base")
    p_base.add_argument("--repo")
    p_base.add_argument("--upstream")
    p_base.add_argument("--no-fetch", action="store_true")
    p_base.set_defaults(func=cmd_base)

    p_init = sub.add_parser("init")
    p_init.add_argument("slug")
    p_init.add_argument("--repo")
    p_init.add_argument("--date")
    p_init.add_argument("--base")
    p_init.set_defaults(func=cmd_init)

    p_diff = sub.add_parser("diff")
    p_diff.add_argument("task_file")
    p_diff.add_argument("chunk_n", type=int)
    p_diff.add_argument("--scratch", required=True)
    p_diff.add_argument("--file", action="append", required=True)
    p_diff.set_defaults(func=cmd_diff)

    p_app = sub.add_parser("apply")
    p_app.add_argument("task_file")
    p_app.add_argument("chunk_n", type=int)
    p_app.add_argument("--diff", required=True)
    p_app.add_argument("--intent", required=True)
    p_app.add_argument("--target", required=True)
    p_app.set_defaults(func=cmd_apply)

    p_com = sub.add_parser("commit")
    p_com.add_argument("task_file")
    p_com.add_argument("--subject", required=True)
    p_com.add_argument("--body")
    p_com.add_argument("--file", action="append", required=True)
    p_com.set_defaults(func=cmd_commit)

    args = parser.parse_args()
    args.func(args)


if __name__ == "__main__":
    main()
