# Rule catalogs, seat ownership, build gates, and CLI checks.
from test_review_check_support import *


def test_build_gate():
    """The repo's lint config decides which rule IDs the build owns, and the verdict counts them only from
    build.json for this head."""
    with scratch_repo():
        rules = Path.home() / ".review-check" / "rules" / f"{Path.cwd().name}.md"
        rules.parent.mkdir(parents=True, exist_ok=True)
        rules.write_text("Files: `**/*.ts`\n\nCI: `Lint` runs `true`; config `.oxlintrc.json`\n")
        config = {"ignorePatterns": ["vendor"], "rules": {
            "@typescript-eslint/no-floating-promises": "error", "@typescript-eslint/await-thenable": "error",
            "no-fallthrough": ["error", {"commentPattern": "skip"}]}}  # options: the fixtures do not speak for it
        base = commit({".oxlintrc.json": json.dumps(config), "a.ts": "const m = new Map();\nexport const v = m.get(1)!;\n",
                       "vendor/b.ts": "export {};\n"}, "lint base")
        head = commit({"a.ts": "const m = new Map();\nexport const v = m.get(1)!;\nexport async function f() { await g(); }\n",
                       "vendor/b.ts": "export async function f() { await g(); }\n"}, "lint change")
        rc.start(f"{base}..{head}")
        run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
        units = {u["file"]: u["id"] for u in json.loads((run / "units.json").read_text())}
        checklist = load_checklist(run)
        a, v = checklist[units["a.ts"]], checklist[units["vendor/b.ts"]]
        assert set(a["tool"]) == {"TS-1", "TS-24"} and not {"TS-1", "TS-24"} & set(a["rules"]), a
        assert "TS-6" not in a["rules"], "Scope: added, and the `!` is on a line the change did not add"
        assert not v["tool"] and "TS-24" in v["rules"], "an ignored path keeps its IDs with the seats"

        def answers(*extra):
            rows(run, *(f"| {uid} | {', '.join(c['rules']) or '-'} | x | `f()` | n/a | | the test code has no such case |"
                        for uid, c in checklist.items()), *extra)

        answers()
        assert rc.verdict(run.name) == 1, "no build.json"
        (run / "build.json").write_text(json.dumps({"head": base, "digest": None, "source": "check-run", "name": "Lint",
                                                    "conclusion": "success", "tail": []}))
        assert rc.verdict(run.name) == 1, "a build result for another head"
        (run / "build.json").write_text(json.dumps({"head": head, "digest": None, "source": "check-run", "name": "Lint",
                                                    "conclusion": "success", "tail": []}))
        answers(f"| {units['a.ts']} | TS-24 | a.ts:3 | `await g()` | pass | | g returns a promise |")
        assert rc.verdict(run.name) == 1, "a seat row for an ID the build owns"
        answers()
        assert rc.verdict(run.name) == 0
        assert (run / "03-verdict.md").read_text().splitlines()[2].startswith("Verdict: APPROVE"), "build pass counts tool IDs"
        Path("a.ts").write_text("dirty\n")
        rc.build(run.name, "--run")  # the live tree can move while the frozen head is checked
        verify = Path("tmp/review-check/verify").resolve()
        assert sh("git", "-C", str(verify), "rev-parse", "HEAD") == head
        assert (verify / "a.ts").read_text() != "dirty\n"
        assert Path("a.ts").read_text() == "dirty\n", "build changed the live tree"
        sh("git", "checkout", "--", "a.ts")
        rc.build(run.name, "--run")  # the persistent worktree is reused
        assert json.loads((run / "build.json").read_text())["conclusion"] == "success"
        (run / "build.json").write_text(json.dumps({"head": head, "digest": None, "source": "command", "name": "true",
                                                    "conclusion": "failure", "tail": ["a.ts(3,30): error TS2304"]}))
        assert rc.verdict(run.name) == 0
        line3 = (run / "03-verdict.md").read_text().splitlines()[2]
        assert line3.startswith("Verdict: REQUEST CHANGES") and line3.endswith("build: fail)"), line3



def test_shards():
    catalog = [{"id": f"C-{n}", "source": "lens.md", "aspect": "lens"} for n in range(1, 501)]
    catalog += [{"id": "PY-1", "source": "lens-python.md", "aspect": "lang"},
                {"id": "T-1", "source": "project.md", "aspect": "repo"}]
    checklist = {f"u{i}": {"rules": [f"C-{n}" for n in range(1, size + 1)], "tool": [], "refs": {}}
                 for i, size in enumerate([80, 70, 70, 70, 70, 70, 70], 1)}
    checklist["u1"]["rules"] += ["PY-1", "T-1", "REF"]
    seats = rc.seat_map(checklist, catalog)
    shards = [p for seat, p in seats.items() if seat.startswith("lens-")]
    assert len(shards) == 3 and sum(p["checks"] for p in shards) == 500, seats
    assert [uid for p in shards for uid in p["units"]] == list(checklist), "units split or out of order"
    assert max(p["checks"] for p in shards) == 210, "whole-unit ranges are not balanced"
    for uid, entry in checklist.items():
        assert set(entry["owners"]) == set(entry["rules"]), "a pair has no owner"
        for rule, owner in entry["owners"].items():
            assert uid in seats[owner]["units"]
            aspect = "lens" if rule.startswith("C-") else {"PY-1": "lang", "T-1": "repo", "REF": "refs"}[rule]
            assert sum(uid in p["units"] for seat, p in seats.items() if seat.split("-")[0] == aspect) == 1
    assert seats["refs"]["route"] == "review.deep", seats
    small = {"u1": {"rules": [f"C-{n}" for n in range(1, 101)]}}
    assert list(rc.seat_map(small, catalog)) == ["lens"], "a single shard must keep its old name"
    large_unit = {"u1": {"rules": [f"C-{n}" for n in range(1, 501)]}}
    assert list(rc.seat_map(large_unit, catalog)) == ["lens"], "a whole unit cannot be split"



def test_repo_rules_origin():
    with scratch_repo("lens-api"):
        base = commit({"value.py": "value = 1\n"}, "base")
        head = commit({"value.py": "value = 2\n"}, "head")
        rules = Path.home() / ".review-check" / "rules" / "lens-api.md"
        rules.parent.mkdir(parents=True, exist_ok=True)
        rules.write_text("Files: `**/*.py`\n- `REPO-901` a project rule\n")
        rc.start(f"{base}..{head}")
        run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
        checklist = load_checklist(run)
        unit = next(iter(checklist.values()))
        assert unit["owners"]["REPO-901"] == "repo", unit
        seats = json.loads((run / "checklist.json").read_text())["seats"]
        assert seats["repo"]["checks"] == 1 and seats["repo"]["route"] == "review.check"


def test_whole_seat():
    """Both design reports are required, but suggestions do not block approval."""
    with scratch_repo("whole-seat"):
        base = commit({"value.py": "value = 1\n"}, "base")
        head = commit({"value.py": "value = 2\n"}, "raise the value for the new plan")
        Path("pr.md").write_text("Raise value so the new plan fits.\n")
        try:
            rc.start(f"{base}..{head}", "--intent", "no-such-file.md")
            raise AssertionError("start must refuse an intent file it cannot read")
        except SystemExit as e:
            assert "cannot read intent no-such-file.md" in str(e), e
        assert not Path("tmp/review-check").exists(), "a refused start leaves no run folder"

        rc.start(f"{base}..{head}", "--intent", "pr.md")
        run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
        seats = json.loads((run / "checklist.json").read_text())["seats"]
        assert seats["whole"] == {"units": list(load_checklist(run)), "checks": 0, "route": "review.deep"}, seats
        assert seats["simplify"] == {"units": list(load_checklist(run)), "checks": 0, "route": "review.check"}, seats
        intent = (run / "intent.md").read_text()
        assert "Raise value so the new plan fits." in intent and "raise the value for the new plan" in intent, intent

        uid, checks = next(iter(load_checklist(run).items()))
        rows(run, f"| {uid} | {', '.join(checks['rules'])} | x | `value = 2` | n/a | | the test code has no case these rules name |")
        verdict = run / "03-verdict.md"
        whole = run / "02-review-whole.md"
        simplify = run / "02-review-simplify.md"
        whole.unlink()
        simplify.unlink()
        assert rc.verdict(run.name) == 1
        assert "seat whole: 02-review-whole.md needs a nonempty `Intent:` line" in verdict.read_text()
        assert "seat simplify: 02-review-simplify.md" in verdict.read_text()

        whole.write_text("Intent: raise the value\n")
        note = f"| {uid} | - | value.py:1 | `value = 2` | note | inline the constant | one caller reads value |\n"
        simplify.write_text("Simplify:\n" + note)
        assert rc.verdict(run.name) == 1
        assert "needs a nonempty `Simplify:`" in verdict.read_text()

        simplify.write_text("Simplify: one caller\n" + note)
        assert rc.verdict(run.name) == 0
        assert "Verdict: APPROVE" in verdict.read_text() and "inline the constant" in verdict.read_text()

        whole.write_text(
            "Status: done x\nUses: 01-units@x\n\nIntent: raise the value for the new plan\n\n"
            f"| {uid} | - | value.py:1 | `value = 2` | ask | potential issue, not confirmed: a reader of the old "
            "value | a caller that compares with 1 |\n")
        assert rc.verdict(run.name) == 0
        assert "Verdict: NEEDS DISCUSSION" in (run / "03-verdict.md").read_text()

    with scratch_repo("docs-only"):
        base = commit({"a.txt": "one\n", "b.rst": "one\n", "c.md": "one\n"}, "base")
        head = commit({"a.txt": "two\n", "b.rst": "two\n", "c.md": "two\n"}, "change notes")
        rc.start(f"{base}..{head}")
        run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
        assert list(json.loads((run / "checklist.json").read_text())["seats"]) == ["whole"]


def test_seat_gaps():
    previous = Path.cwd()
    with tempfile.TemporaryDirectory() as folder:
        try:
            os.chdir(folder)
            sh("git", "init", "-qb", "main")
            sh("git", "config", "user.email", "t@t")
            sh("git", "config", "user.name", "t")
            base = commit({"util.py": "value = 1\n", "README.md": "old docs\n"}, "base")
            head = commit({"util.py": "value = 2\n", "README.md": "new docs\n"}, "head")
            catalog = [{"id": f"C-{n}", "text": "x", "source": "lens.md", "aspect": "lens", "files": ["**/*.py"], "applies": None,
                        "check": [], "scope": None} for n in range(1, 6)]
            with patch.object(rc, "load_rules", return_value=catalog):
                rc.start(f"{base}..{head}")
            run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
            checklist = load_checklist(run)
            units = {u["file"]: u["id"] for u in json.loads((run / "units.json").read_text())}
            uid, docs = units["util.py"], units["README.md"]
            # Keep this test small, with two named owners and one foreign answer.
            checklist[uid]["rules"] = ["C-1", "PY-3"]
            checklist[uid]["owners"] = {"C-1": "lens-1", "PY-3": "lang"}
            seats = {"lens-1": {"units": [uid], "checks": 1}, "lang": {"units": [uid], "checks": 1}}
            (run / "checklist.json").write_text(json.dumps(checklist | {"seats": seats}))
            row = f"| {uid} | PY-3 | util.py:1 | `value = 2` | pass | | the value has no caller |\n"
            (run / "02-review-lens-1.md").write_text(row)
            # A stray seat cannot fill a named owner's gap. The chair covers a unit with no rules.
            (run / "02-review-stray.md").write_text(row)
            rows(run, f"| {docs} | - | README.md:1 | `new docs` | pass | | this unit only changes prose |")
            with redirect_stdout(StringIO()) as out:
                assert rc.verdict(run.name) == 1
            (run / "02-review-lens-1.md").write_text(row.replace("PY-3", "C-1"))
            chair = run / "02-review.md"
            docs_row = chair.read_text()
            chair.write_text(docs_row + row)
            with redirect_stdout(StringIO()) as out:
                assert rc.verdict(run.name) == 1, "a chair row cannot replace the lang seat's answer"
            assert "Verdict: APPROVE" not in (run / "03-verdict.md").read_text()
            chair.write_text(docs_row)
            (run / "02-review-lang.md").write_text(row)
            with redirect_stdout(StringIO()):
                assert rc.verdict(run.name) == 0
            assert "Verdict: APPROVE" in (run / "03-verdict.md").read_text()
            (run / "02-review-lens-1.md").write_text(row.replace("PY-3", "C-1, L-13"), encoding="utf-8")
            with redirect_stdout(StringIO()) as out:
                assert rc.verdict(run.name) == 1, "an unknown ID must keep the verdict incomplete"
        finally:
            os.chdir(previous)



def test_cli_encoding():
    """An ASCII console escapes Unicode rows without changing the verdict or exit code."""
    previous = Path.cwd()
    with tempfile.TemporaryDirectory() as d:
        try:
            os.chdir(d)
            sh("git", "init", "-qb", "main")
            sh("git", "config", "user.email", "t@t")
            sh("git", "config", "user.name", "t")
            base = commit({"util.py": "def helper():\n    return 1\n"}, "console base")
            head = commit({"util.py": "def helper():\n    return '合意'\n"}, "console head")
            target = f"{base}..{head}"
            rc.start(target)
            run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
            checklist = load_checklist(run)
            rows(run, *(f"| {uid} | {', '.join(c['rules']) or '-'} | x | `return '合意'` | n/a | | "
                        "the test code has no case these rules name |" for uid, c in checklist.items()),
                 "| u1 | - | util.py:2 | `return '合意'` | note | helper → 合意 | caller logs the helper result |")
            script = str(HERE / "review_check.py")
            with TextIOWrapper(BytesIO(), encoding="ascii") as output:
                with redirect_stdout(output), patch.object(sys, "argv", [script, "verdict", run.name]):
                    try:
                        runpy.run_path(script, run_name="__main__")
                        raise AssertionError("the CLI must exit with its verdict result")
                    except SystemExit as e:
                        assert e.code == 0, e
                output.flush()
                assert "helper \\u2192 \\u5408\\u610f" in output.buffer.getvalue().decode("ascii")
            verdict = (run / "03-verdict.md").read_text(encoding="utf-8")
            assert "Verdict: APPROVE" in verdict and "helper → 合意" in verdict
            output = StringIO()
            with redirect_stdout(output), patch.object(sys, "argv", [script, "verdict", run.name]):
                try:
                    runpy.run_path(script, run_name="__main__")
                    raise AssertionError("the CLI must exit with its verdict result")
                except SystemExit as e:
                    assert e.code == 0, e
            assert "helper → 合意" in output.getvalue()

            env = dict(os.environ, LC_ALL="C", PYTHONUTF8="0", PYTHONCOERCECLOCALE="0", PYTHONIOENCODING="ascii")
            result = subprocess.run([sys.executable, script, "start", target], env=env,
                                    capture_output=True, encoding="utf-8", errors="replace")
            assert result.returncode == 0, result.stderr
            next_run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-02"
            assert "return '合意'" in (next_run / "head/util.py").read_text(encoding="utf-8")
        finally:
            os.chdir(previous)



def test_rust_function_range():
    """universal-ctags gives a Rust fn no end line, so the unit must still span the whole body,
    or a pass row that quotes a body line fails its quote check."""
    with tempfile.TemporaryDirectory() as d:
        src = Path(d) / "notice.rs"
        # The U+2028 in the tag line once split the ctags JSON (a bug hit on a fixture file).
        src.write_text('fn waiting_notice(new: &str) -> Option<String> { // \u2028\n'
                       '    if new != "waiting" {\n        return None;\n    }\n'
                       '    Some(format!("{} needs you", new))\n}\n\nfn other() {}\n')
        assert ("waiting_notice", 1, 6) in rc.functions(src), rc.functions(src)



def test_ruff_gate():
    """A ruff config in pyproject.toml decides which Python rule IDs the build owns, file by file."""
    with scratch_repo():
        rules = Path.home() / ".review-check" / "rules" / f"{Path.cwd().name}.md"
        rules.parent.mkdir(parents=True, exist_ok=True)
        rules.write_text("CI: `Lint` runs `ruff check`; config `.oxlintrc.json, pyproject.toml`\n")
        toml = '[tool.ruff.lint]\nselect = ["E", "BLE"]\n[tool.ruff.lint.per-file-ignores]\n"tests/*" = ["BLE001"]\n'
        code = "def f(job):\n    try:\n        job()\n    except:\n        pass\n    try:\n        job()\n    except Exception:\n        pass\n"
        base = commit({"pyproject.toml": toml, ".oxlintrc.json": "{}", "a.py": "\n", "tests/t.py": "\n"}, "ruff base")
        head = commit({"a.py": code, "tests/t.py": code}, "ruff change")
        rc.start(f"{base}..{head}")
        run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
        units = {u["file"]: u["id"] for u in json.loads((run / "units.json").read_text())}
        checklist = load_checklist(run)
        a, t = checklist[units["a.py"]], checklist[units["tests/t.py"]]
        assert {"PY-7", "PY-29"} <= set(a["tool"]) and not {"PY-7", "PY-29"} & set(a["rules"]), a
        assert "PY-7" in t["tool"] and "PY-29" in t["rules"], "a per-file ignore keeps that ID with the seats"



def test_catalog():
    """Rule IDs are unique, every regex compiles, and every `Check:` has bad, good, and exception fixtures."""
    catalog = rc.load_rules(sorted((HERE.parent / "references").glob("lens*.md")))
    ids = [r["id"] for r in catalog]
    assert len(ids) == len(set(ids)), sorted(i for i in ids if ids.count(i) > 1)
    for r in catalog:
        assert r["scope"] in (None, "added"), r["id"]
        for c in r["check"]:
            tool, _, name = c.partition(":")
            fixtures = HERE.parent / "fixtures" / tool / name
            assert tool in ("oxlint", "ruff") and all(list(fixtures.glob(f"{k}.*")) for k in ("bad", "good", "exception")), c



def test_fixtures():
    """Each `Check:` rule hits every `// expect` (or `# expect`) line of bad.* and nothing in good.* or
    exception.*, with the tool on PATH (for a repo's own oxlint: PATH=<repo>/node_modules/.bin:$PATH)."""
    lines = {"oxlint": lambda out: {d["labels"][0]["span"]["line"] for d in json.loads(out)["diagnostics"]},
             "ruff": lambda out: {d["location"]["row"] for d in json.loads(out)}}
    for r in rc.load_rules(sorted((HERE.parent / "references").glob("lens*.md"))):
        for c in r["check"]:
            tool, _, rule = c.partition(":")
            if not shutil.which(tool):
                print(f"fixtures skipped: {tool} is not on PATH ({r['id']})")
                continue
            root = HERE.parent / "fixtures" / tool
            for f in sorted((root / rule).iterdir()):
                cmd = ["oxlint", "--type-aware", "-A", "all", "-D", rule, "-f", "json", str(f)] if tool == "oxlint" else \
                    ["ruff", "check", "--isolated", "--no-cache", "--select", rule, "--output-format", "json", str(f)]
                out = subprocess.run(cmd, cwd=root, capture_output=True, text=True).stdout
                marker = "# expect" if tool == "ruff" else "// expect"
                want = {i for i, l in enumerate(f.read_text().splitlines(), 1) if marker in l}
                assert lines[tool](out) == want, (r["id"], f.name, lines[tool](out), want)

