"""Atomic file writes, non-blocking flock locks, and step-input staleness helpers for code-review scripts.

Extracted from kit references/step_run.py and references/step_inputs.py so review_check.py and
review_walk.py have no dependency on the dynamic step-run compiler.
"""

from contextlib import contextmanager
import fcntl
import hashlib
import os
from pathlib import Path
import stat
import tempfile


def write_step(file, text):
    file = Path(file)
    fd, name = tempfile.mkstemp(dir=file.parent, prefix=f"{file.stem}.", suffix=".tmp")
    temporary = Path(name)
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            mode = stat.S_IMODE(file.stat().st_mode) if file.exists() else 0o644
            os.fchmod(stream.fileno(), mode)
            stream.write(text)
        os.replace(temporary, file)
    finally:
        temporary.unlink(missing_ok=True)


@contextmanager
def step_lock(folder, step, command="take"):
    lock = Path(folder) / f"{step}.lock"
    fd = os.open(lock, os.O_CREAT | os.O_WRONLY, 0o600)
    try:
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            raise SystemExit(f"{step} is locked by a running {command}; wait for it") from None
        yield
    finally:
        os.close(fd)


def needs(folder, step):
    line = (Path(folder) / f"{step}.md").read_text(encoding="utf-8").splitlines()[1]
    return [n.strip().split("@")[0] for n in line.removeprefix("Uses:").split(",") if n.strip()]


def revision(folder, step):
    if not (Path(folder) / f"{step}.md").exists():
        return ""
    rest = (Path(folder) / f"{step}.md").read_text(encoding="utf-8").split("\n", 1)[1]
    return hashlib.sha1(rest.encode()).hexdigest()[:12]


def status_of(folder, step):
    return (Path(folder) / f"{step}.md").read_text(encoding="utf-8").splitlines()[0].removeprefix("Status: ")


def waiting(folder, need):
    return [n for n in need if status_of(folder, n).split()[0] not in ("done", "skipped")]


def stale(folder, step, rev=revision):
    line = (Path(folder) / f"{step}.md").read_text(encoding="utf-8").splitlines()[1]
    used = dict(u.strip().split("@", 1) for u in line.removeprefix("Uses:").split(",") if "@" in u)
    return [n for n, r in used.items() if rev(folder, n) != r]


def stale_before(folder, need, rev=revision):
    found, seen, queue = [], set(), list(need)
    while queue:
        step = queue.pop(0)
        if step in seen or not (Path(folder) / f"{step}.md").exists() or status_of(folder, step).split()[0] != "done":
            continue
        seen.add(step)
        if old := stale(folder, step, rev):
            found.append((step, old))
        queue += needs(folder, step)
    return found
