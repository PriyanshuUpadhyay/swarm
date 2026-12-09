"""Atomic file writes, non-blocking flock locks, and step-input staleness helpers.

Single owner for `write_step`, `step_lock`, `needs`, `status_of`, `waiting`, `stale`, and
`stale_before`; `review_check.py`, `review_walk.py`, and legacy `references/step_*.py` all import
from here so there is no second copy.
"""

from contextlib import contextmanager
import fcntl
import os
from pathlib import Path
import stat
import tempfile


def write_step(file, text):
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


def status_of(folder, step):
    return (Path(folder) / f"{step}.md").read_text(encoding="utf-8").splitlines()[0].removeprefix("Status: ")


def waiting(folder, need):
    """The needed steps that are not done or skipped yet."""
    return [n for n in need if status_of(folder, n).split()[0] not in ("done", "skipped")]


def stale(folder, step, rev):
    line = (Path(folder) / f"{step}.md").read_text(encoding="utf-8").splitlines()[1]
    used = dict(u.strip().split("@", 1) for u in line.removeprefix("Uses:").split(",") if "@" in u)
    return [n for n, r in used.items() if rev(folder, n) != r]


def stale_before(folder, need, rev):
    """(step, its changed inputs) for each done step on the chain before a step whose own input changed.
    A step that is not done ends the walk on its branch, and so does a name with no step file, which a
    hand-written Uses line can hold."""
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
