# Step runner test commands cases and helpers.
from test_step_run_support import *


def test_command_wrong_count(folder):
    for command, count in (("start", 2), ("status", 1), ("take", 3), ("done", 3)):
        usage = next(line.strip() for line in step_run.__doc__.splitlines()
                     if line.strip().split()[:1] == [command])
        for args in ((), ("unused",) * (count - 1), ("unused",) * (count + 1)):
            out = run(command, *args)
            assert out.returncode == 1 and usage in out.stderr, out.stderr
            assert "Traceback" not in out.stderr, out.stderr
    # done never takes --force, and a refused call changes neither the step file nor events.log.
    file = folder / "01-ask.md"
    original = file.read_text(encoding="utf-8")
    events = (folder / "events.log").read_text(encoding="utf-8")
    for args in ((folder, "01-ask", "#1", "--force"), ("--force", folder, "01-ask", "#1")):
        out = run("done", *args)
        assert out.returncode == 1 and "done <folder> <step>" in out.stderr, out.stderr
        assert file.read_text(encoding="utf-8") == original
        assert (folder / "events.log").read_text(encoding="utf-8") == events


def test_no_lock_path_mutation(folder):
    # A filesystem without hard links must not change the acquisition path.
    with patch.object(step_run.os, "link", side_effect=OSError("no hard links")), \
            patch.object(step_run.os, "rename", side_effect=AssertionError("lock rename")):
        with step_run.step_lock(folder, "01-ask"):
            pass
    assert (folder / "01-ask.lock").exists()


def test_claim_failure_log(folder):
    file = folder / "01-ask.md"
    original = file.read_text(encoding="utf-8")
    events = (folder / "events.log").read_text(encoding="utf-8")

    def failed(path):
        raise RuntimeError("callers failed")

    try:
        try:
            step_run.take(folder, "01-ask", "hook", on_claim=failed)
            raise AssertionError("claim hook must raise")
        except RuntimeError as error:
            assert str(error) == "callers failed"
        assert file.read_text(encoding="utf-8").startswith("Status: active hook #")
        assert (folder / "events.log").read_text(encoding="utf-8").splitlines()[-1].endswith(
            "\t01-ask\ttake hook failed: callers failed")
        with step_run.step_lock(folder, "01-ask"):
            pass
    finally:
        file.write_text(original, encoding="utf-8")
        (folder / "events.log").write_text(events, encoding="utf-8")


def test_plain_controls():
    assert hasattr(step_run, "plain"), "step_run must own the shared plain helper"
    text = "\tindented\nnext\r\x1b\x01\x7f\x85"
    assert step_run.plain(text) == "\tindentednext"
    assert step_run.plain(text, keep_newlines=True) == "\tindented\nnext"
    assert step_run.plain("a\u2028b\u2029c") == "abc"
    assert step_run.plain("a\u2028b\u2029c", keep_newlines=True) == "a\nb\nc"


def test_claim_failure_log_one_line(folder):
    file = folder / "01-ask.md"
    original = file.read_text(encoding="utf-8")
    events = (folder / "events.log").read_text(encoding="utf-8")

    def failed(path):
        raise RuntimeError("\x1ba\u2028b\u2029c\x7f")

    try:
        with redirect_stdout(StringIO()):
            try:
                step_run.take(folder, "01-ask", "hook", on_claim=failed)
                raise AssertionError("claim hook must raise")
            except RuntimeError:
                pass
        lines = (folder / "events.log").read_text(encoding="utf-8").splitlines()
        assert len(lines) == len(events.splitlines()) + 1, "each event must occupy one line"
        assert lines[-1].endswith("\t01-ask\ttake hook failed: a b c"), lines[-1]
    finally:
        file.write_text(original, encoding="utf-8")
        (folder / "events.log").write_text(events, encoding="utf-8")


def test_utf8_and_lock_context(folder):
    file = folder / "02-look.md"
    original = file.read_text(encoding="utf-8")
    dependency = folder / "01-ask.md"
    original_dependency = dependency.read_text(encoding="utf-8")
    original_events = (folder / "events.log").read_text(encoding="utf-8")
    dependency.write_text(original_dependency + "合意\n", encoding="utf-8")
    file.write_text(original + "合意\n", encoding="utf-8")
    # Disable C-locale coercion, UTF-8 mode, and UTF-8 stream output independently.
    env = dict(os.environ, LC_ALL="C", PYTHONUTF8="0", PYTHONCOERCECLOCALE="0", PYTHONIOENCODING="ascii")
    try:
        out = subprocess.run([sys.executable, SCRIPT, "take", str(folder), "02-look", "ascii-owner"],
                             env=env, capture_output=True, text=True)
        assert out.returncode == 0, out.stderr
        assert "\\u5408\\u610f" in out.stdout
        assert "Uses: 01-ask@" in file.read_text(encoding="utf-8")
        out = subprocess.run([sys.executable, SCRIPT, "status", str(folder)],
                             env=env, capture_output=True, text=True)
        assert out.returncode == 0, out.stderr
        file.write_text(file.read_text(encoding="utf-8").replace("- [ ] what the sources say: ",
                                                             "- [x] what the sources say: 合意"), encoding="utf-8")
        out = subprocess.run([sys.executable, SCRIPT, "done", str(folder), "02-look", claim(folder, "02-look")],
                             env=env, capture_output=True, text=True)
        assert out.returncode == 0, out.stderr
        assert "合意" in file.read_text(encoding="utf-8")
        with step_run.step_lock(folder, "01-ask"):
            try:
                step_run.take(folder, "01-ask", "a")
                raise AssertionError("take must refuse a held lock")
            except SystemExit as error:
                assert error.__suppress_context__, "lock refusal must hide the lock error"
    finally:
        file.write_text(original, encoding="utf-8")
        dependency.write_text(original_dependency, encoding="utf-8")
        (folder / "events.log").write_text(original_events, encoding="utf-8")


def test_cli_output(folder):
    file = folder / "01-ask.md"
    original = file.read_text(encoding="utf-8")
    original_events = (folder / "events.log").read_text(encoding="utf-8")
    env = {**os.environ, "PYTHONIOENCODING": "ascii"}
    out = subprocess.run([sys.executable, SCRIPT, "take", str(folder), "01-ask", "合意"],
                         env=env, capture_output=True, text=True)
    assert out.returncode == 0, out.stderr
    assert "active \\u5408\\u610f" in out.stdout
    assert file.read_text(encoding="utf-8").startswith("Status: active 合意 #")
    file.write_text(original, encoding="utf-8")
    with subprocess.Popen([sys.executable, SCRIPT, "take", str(folder), "01-ask", "a"],
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE) as child:
        child.stdout.close()
        errors = child.stderr.read()
        assert child.wait() == 0 and not errors, errors
    file.write_text(original, encoding="utf-8")
    (folder / "events.log").write_text(original_events, encoding="utf-8")


def test_atomic_step_writes(folder):
    file = folder / "01-ask.md"
    original = file.read_text(encoding="utf-8")
    original_events = (folder / "events.log").read_text(encoding="utf-8")
    real_replace = os.replace
    previous = original
    replacements = []
    sources = []

    def check_replace(source, destination):
        nonlocal previous
        assert source.parent == file.parent and source.suffix == ".tmp" and destination == file
        with (folder / "01-ask.lock").open("a", encoding="utf-8") as contender:
            try:
                fcntl.flock(contender.fileno(), fcntl.LOCK_EX | fcntl.LOCK_NB)
            except BlockingIOError:
                pass
            else:
                raise AssertionError("take and done must hold the step lock during replacement")
        assert file.read_text(encoding="utf-8") == previous, "readers must keep seeing the complete old file"
        next_text = source.read_text(encoding="utf-8")
        assert next_text and next_text.startswith("Status: ")
        real_replace(source, destination)
        previous = next_text
        replacements.append(destination)
        sources.append(source)

    with redirect_stdout(StringIO()), patch.object(step_run.os, "replace", check_replace):
        step_run.take(folder, "01-ask", "atomic", need=[])
        assert replacements == [file], "take must replace the file atomically"
        step_run.done(folder, "01-ask", claim(folder, "01-ask"), rev="atomic")
        assert replacements == [file, file], "done must replace the file atomically"
    assert file.read_text(encoding="utf-8") == previous and not file.with_suffix(".md.tmp").exists()
    assert len(set(sources)) == 2 and not any(source.exists() for source in sources), "each write needs its own temporary file"
    file.write_text(original, encoding="utf-8")
    (folder / "events.log").write_text(original_events, encoding="utf-8")
