# Whole-line answers and review carry-forward checks.
from test_review_check_support import *


def test_answers():
    """Only a whole new line at the ask's location lets an answer close it."""
    previous = Path.cwd()
    with tempfile.TemporaryDirectory() as d:
        try:
            os.chdir(d)
            sh("git", "init", "-qb", "main")
            sh("git", "config", "user.email", "t@t")
            sh("git", "config", "user.name", "t")
            base = commit({"util.py": "def helper():\n    return 1\n"}, "answer base")
            source_with_separator = 'x = f("`: ", 1)'
            head = commit({"util.py": f"def helper():\n    return 2\n    {source_with_separator}\n"}, "answer change")
            rc.start(f"{base}..{head}")
            run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
            assert json.loads((run / "target.json").read_text())["patch"] is False

            def ask(run, quote, line=2):
                checklist = load_checklist(run)
                uid, checks = next(iter(checklist.items()))
                rows(run, f"| {uid} | {', '.join(checks['rules']) or '-'} | x | `{quote}` | n/a | | "
                     "the test code has no case these rules name |",
                     f"| {uid} | - | util.py:{line} | `{quote}` | ask | may change a caller | caller expects 1 |")

            ask(run, "return 2")
            answer = "- util.py `return 2`: user approved the return value in the contract\n"
            (run / "answers.md").write_text(answer)
            assert rc.verdict(run.name) == 0
            verdict = (run / "03-verdict.md").read_text()
            assert verdict.splitlines()[2].startswith("Verdict: APPROVE"), verdict
            approved_uses = verdict.splitlines()[1]

            # A row quotes reviewed source, so ESC, DEL and C1 bytes must not reach the terminal (trust boundary).
            review = run / "02-review.md"
            control_problem = "\x1b[31m\x7fmay\x85 change a caller"
            review.write_text(review.read_text().replace("may change a caller", control_problem))
            output = StringIO()
            with redirect_stdout(output):
                assert rc.verdict(run.name) == 0
            assert not any(c in output.getvalue() for c in "\x1b\x7f\x85"), "terminal output must remove control bytes"
            assert control_problem in (run / "03-verdict.md").read_text(), "the verdict file keeps the exact row text"

            ask(run, "return 2")

            (run / "answers.md").write_text("- util.py `return 2`: user approved `helper`: returns 2\n")
            assert rc.verdict(run.name) == 0
            verdict = (run / "03-verdict.md").read_text()
            assert verdict.splitlines()[2].startswith("Verdict: APPROVE"), "answer code followed by a colon must close the ask"

            ask(run, source_with_separator, 3)
            source_answer = f"- util.py `{source_with_separator}`: user approved the separator in the contract\n"
            (run / "answers.md").write_text(source_answer)
            assert rc.verdict(run.name) == 0
            verdict = (run / "03-verdict.md").read_text()
            assert "0 fix, 0 ask, 0 note, 1 answered" in verdict, "a source separator must not leave the ask open"
            assert verdict.count("Answered:") == 1, "alternatives belong to one answer line"
            ask(run, "return 2")
            (run / "answers.md").write_text("- util.py `return 2`: user approved `helper`: ok\n")
            assert rc.verdict(run.name) == 0, "only the matched answer text gets the GENERIC check"
            (run / "answers.md").write_text("- other.py `return 2`: user approved `helper`: ok\n")
            assert rc.verdict(run.name) == 1, "an unmatched line checks its shortest answer text"

            for separator in ("\x85", "\u2028", "\u2029", "\x0b", "\x0c", "\x1c", "\x1d", "\x1e"):
                text = f"user approved{separator}the value"
                (run / "answers.md").write_text(f"- util.py `return 2`: {text}\n", encoding="utf-8")
                assert rc.answers(run / "answers.md") == [[("util.py", "return 2", text)]], repr(separator)

            for text in ("ok", "fix: ok", "Fix: ok", "FIX: ok", "fix:ok", "fix:", "FIX:   ", " Fix: ok. "):
                (run / "answers.md").write_text(f"- util.py `return 2`: {text}\n")
                assert rc.verdict(run.name) == 1, "a bare ok is not an answer, even with fix:"
                verdict = (run / "03-verdict.md").read_text()
                assert "an answer needs" in verdict and "INCOMPLETE" in verdict, verdict
                assert approved_uses != verdict.splitlines()[1], "an edit to the first answer line changes Uses"

            for text in ("- util.py `return`: user approved this value\n",
                         "- other.py `return 2`: user approved this value\n"):
                (run / "answers.md").write_text(text)
                assert rc.verdict(run.name) == 0
                verdict = (run / "03-verdict.md").read_text()
                assert "NEEDS DISCUSSION" in verdict and "closes 0 asks" in verdict, verdict
            ask(run, "return 1")
            (run / "answers.md").write_text("- util.py `return 1`: user approved the old value\n")
            assert rc.verdict(run.name) == 0
            verdict = (run / "03-verdict.md").read_text()
            assert "NEEDS DISCUSSION" in verdict and "closes 0 asks" in verdict, "removed lines cannot close asks"
            ask(run, "return 2")
            with (run / "02-review.md").open("a") as f:
                f.write("| u1 | - | util.py:2 | `return 2` | ask | another caller | second caller expects 1 |\n")
            (run / "answers.md").write_text(answer)
            assert rc.verdict(run.name) == 0
            verdict = (run / "03-verdict.md").read_text()
            assert "2 answered" in verdict and "closes 2 asks" in verdict, verdict
            ask(run, "return 2")
            (run / "answers.md").write_text("- util.py `return 2`: fix: test_helper fails at " + head[:7] + "\n")
            assert rc.verdict(run.name) == 0
            verdict = (run / "03-verdict.md").read_text()
            assert verdict.splitlines()[2].startswith("Verdict: REQUEST CHANGES"), verdict
            assert f"- fix `util.py:2` fix: test_helper fails at {head[:7]} (proof: caller expects 1)" in verdict, verdict
            for text in (f"Fix:test_helper fails at {head[:7]}", f"FIX: test_helper fails at {head[:7]}"):
                (run / "answers.md").write_text(answer + f"- util.py `return 2`: {text}\n")
                assert rc.verdict(run.name) == 0
                verdict = (run / "03-verdict.md").read_text()
                assert verdict.splitlines()[2].startswith("Verdict: REQUEST CHANGES"), verdict
                assert f"- fix `util.py:2` {text} (proof: caller expects 1)" in verdict, verdict

            (run / "answers.md").write_text(answer)
            assert rc.verdict(run.name) == 0
            rc.start(f"{base}..{head}")
            rerun = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-02"
            assert (rerun / "answers-before.md").read_text() == answer
            ask(rerun, "return 2")
            assert rc.verdict(rerun.name) == 0
            verdict = (rerun / "03-verdict.md").read_text()
            assert verdict.splitlines()[2].startswith("Verdict: NEEDS DISCUSSION"), verdict
            assert "History: util.py `return 2`: user approved" in verdict, verdict
            changed = commit({"util.py": "def helper():\n    return 3\n"}, "answer line changed")
            Path("util.py").write_text("def helper():\n    return 4\n")
            folders = set(Path("tmp/review-check").iterdir())
            result = rerun / "03-verdict.md"
            open_verdict = result.read_text()
            for prior_verdict in (None, "Status: blocked gate failed\nUses:\nVerdict: INCOMPLETE\n", open_verdict):
                if prior_verdict is None:
                    result.unlink()
                else:
                    result.write_text(prior_verdict)
                for target in (f"{head}..{changed}", "local"):
                    try:
                        rc.start(target)
                        raise AssertionError("a new range above an unfinished review must be refused")
                    except SystemExit as e:
                        assert rerun.name in str(e) and "answers.md" in str(e) and f"verdict {rerun.name}" in str(e), e
                    assert set(Path("tmp/review-check").iterdir()) == folders, "a refused start creates no folder"
            patch_file = Path("tmp/part.patch")
            patch_file.write_text(sh("git", "diff", *rc.PLAIN, head, changed) + "\n")
            rc.start(f"{head}..{changed}", "--patch", str(patch_file))
            partial = Path("tmp/review-check") / f"range-{head[:7]}-{changed[:7]}-01"
            assert json.loads((partial / "target.json").read_text())["patch"] is True
            assert not (partial / "answers-before.md").exists(), "--patch bypasses guard and carry-forward"
            ask(partial, "return 3")
            assert rc.verdict(partial.name) == 0
            newer = partial.stat().st_mtime + 10
            os.utime(partial, (newer, newer))
            latest_answer = "- util.py `return 2`: user approved the value in an earlier answer\n"
            (rerun / "answers.md").write_text(latest_answer)
            assert rc.verdict(rerun.name) == 0
            rc.start(f"{head}..{changed}")
            new_run = Path("tmp/review-check") / f"range-{head[:7]}-{changed[:7]}-02"
            assert (new_run / "answers-before.md").read_text() == latest_answer
            ask(new_run, "return 3")
            (new_run / "answers.md").write_text(answer)
            assert rc.verdict(new_run.name) == 0
            verdict = (new_run / "03-verdict.md").read_text()
            assert verdict.splitlines()[2].startswith("Verdict: NEEDS DISCUSSION"), verdict
            assert "Answered: util.py `return 2` closes 0 asks" in verdict, verdict
            assert "History:" not in verdict, verdict
            (rerun / "answers.md").unlink()
            (rerun / "answers.md").write_text(latest_answer)
            newer = new_run.stat().st_mtime + 10
            os.utime(rerun, (newer, newer))
            assert rerun.stat().st_mtime > new_run.stat().st_mtime
            later = commit({"util.py": "def helper():\n    return 4\n"}, "after open patch ask")
            folders = set(Path("tmp/review-check").iterdir())
            try:
                rc.start(f"{changed}..{later}")
                raise AssertionError("the descendant run with an open ask must block a new range")
            except SystemExit as e:
                assert new_run.name in str(e), "the guard must choose the descendant run despite the older run's mtime"
            assert set(Path("tmp/review-check").iterdir()) == folders
            (new_run / "answers.md").write_text("- util.py `return 3`: user approved the value in the contract\n")
            assert rc.verdict(new_run.name) == 0
            rc.start(f"{changed}..{later}")
            after_patch = Path("tmp/review-check") / f"range-{changed[:7]}-{later[:7]}-01"
            assert (after_patch / "answers-before.md").read_text() == (new_run / "answers.md").read_text()
            ask(after_patch, "return 4")
            assert rc.verdict(after_patch.name) == 0
            rc.start(f"{changed}..{later}")
            same_head = Path("tmp/review-check") / f"range-{changed[:7]}-{later[:7]}-02"
            ask(same_head, "return 4")
            assert rc.verdict(same_head.name) == 0
            assert "0 fix, 1 ask" in (same_head / "03-verdict.md").read_text()
            Path("util.py").write_text("def helper():\n    return 5\n")
            folders = set(Path("tmp/review-check").iterdir())
            try:
                rc.start("local")
                raise AssertionError("local must refuse an open ask at the same head")
            except SystemExit as e:
                assert same_head.name in str(e) and "answers.md" in str(e), e
            assert set(Path("tmp/review-check").iterdir()) == folders
            same_head_answer = "- util.py `return 4`: user approved the value in the contract\n"
            (same_head / "answers.md").write_text(same_head_answer)
            assert rc.verdict(same_head.name) == 0
            assert "Verdict: APPROVE" in (same_head / "03-verdict.md").read_text()
            assert "0 fix, 1 ask" in (after_patch / "03-verdict.md").read_text(), "the older run remains superseded"
            rc.start("local")
            local = sorted(Path("tmp/review-check").glob("local-*"))[-1]
            assert (local / "answers-before.md").read_text() == same_head_answer
        finally:
            os.chdir(previous)


def test_defect_ask():
    """A defect ask stays open on a bare answer and closes with fix:, disproved: or limit:."""
    with scratch_repo():
        base = commit({"util.py": "def helper():\n    return 1\n"}, "defect base")
        head = commit({"util.py": "def helper():\n    return 2\n"}, "defect change")
        rc.start(f"{base}..{head}")
        run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
        uid, checks = next(iter(load_checklist(run).items()))

        def ask(problem, rule="-"):
            rows(run, f"| {uid} | {', '.join(r for r in checks['rules'] if r != rule) or '-'} | x | `return 2` | n/a | | "
                 "the test code has no case these rules name |",
                 f"| {uid} | {rule} | util.py:2 | `return 2` | ask | {problem} | a caller that expects 1 |")

        def answer(text):
            (run / "answers.md").write_text(f"- util.py `return 2`: {text}\n")
            code = rc.verdict(run.name)
            return code, (run / "03-verdict.md").read_text()

        still_open = "Open: util.py `return 2`: a defect ask closes only with fix:, disproved: and a quoted line in backticks, or limit:"
        for problem, rule in (("potential issue, not confirmed: an old caller can throw", "-"),
                              ("older defects: two callers can throw", "-"),
                              ("potential issue, not confirmed: an old caller can throw", checks["rules"][0])):
            ask(problem, rule)
            for text in ("A, accept as the chair recommends", "disproved: A", "disproved: ``"):
                code, verdict = answer(text)
                assert code == 0 and "0 fix, 1 ask, 0 note, 0 answered" in verdict and still_open in verdict, (problem, rule, text, verdict)
        ask("potential issue, not confirmed: an old caller can throw")

        code, verdict = answer("disproved: ok")
        assert code == 1 and "an answer needs a record the user approved or a failing test" in verdict, verdict

        for text, count in (("disproved: `rg helper` finds no caller that reads the value", "1 answered, 0 limit"),
                            ("limit: old callers are gone after the next deploy", "0 answered, 1 limit"),
                            (f"fix: test_helper fails at {head[:7]}", "1 fix, 0 ask")):
            code, verdict = answer(text)
            assert code == 0 and count in verdict, (text, verdict)

        ask("why 2 and not 3?")
        code, verdict = answer("limit: not now")
        assert "1 ask" in verdict and still_open not in verdict, "a plain question is not called a defect ask"

    with scratch_repo("quote"):
        base = commit({"note.py": 'label = "`a`: b"\n'}, "quote base")
        head = commit({"note.py": 'label = "`a`: c"\n'}, "quote change")
        rc.start(f"{base}..{head}")
        run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
        uid, checks = next(iter(load_checklist(run).items()))
        rows(run, f"| {uid} | {', '.join(checks['rules']) or '-'} | x | `label =` | n/a | | the test code has no case these rules name |",
             f"| {uid} | - | note.py:1 | `label =` | ask | potential issue, not confirmed: a reader can break | a reader of b |")
        (run / "answers.md").write_text('- note.py `label = "`a`: c"`: A\n')
        rc.verdict(run.name)
        assert 'Open: note.py `label = "`a`: c"`: a defect ask' in (run / "03-verdict.md").read_text(), "a quote that holds `: is not cut"


def test_refuted_fix():
    """A fix that a second seat refutes in 02-refute.md becomes an open ask; the owner still decides."""
    previous = Path.cwd()
    with tempfile.TemporaryDirectory() as d:
        try:
            os.chdir(d)
            sh("git", "init", "-qb", "main")
            sh("git", "config", "user.email", "t@t")
            sh("git", "config", "user.name", "t")
            base = commit({"util.py": "def helper():\n    return 1\n"}, "refute base")
            head = commit({"util.py": "def helper():\n    return 2\n"}, "refute change")
            rc.start(f"{base}..{head}")
            run = Path("tmp/review-check") / f"range-{base[:7]}-{head[:7]}-01"
            uid, checks = next(iter(load_checklist(run).items()))
            rows(run, f"| {uid} | {', '.join(checks['rules']) or '-'} | x | `return 2` | n/a | | "
                 "the test code has no case these rules name |",
                 f"| {uid} | - | util.py:2 | `return 2` | fix | breaks a caller | caller expects 1 |")
            assert rc.verdict(run.name) == 0
            assert "Verdict: REQUEST CHANGES" in (run / "03-verdict.md").read_text()
            (run / "02-refute.md").write_text("| file:line | quote | result | proof |\n|---|---|---|---|\n"
                                              "| util.py:2 | `return 2` | refuted | no caller reads the value; rg finds no use of helper |\n")
            assert rc.verdict(run.name) == 0
            verdict = (run / "03-verdict.md").read_text()
            assert verdict.splitlines()[2].startswith("Verdict: NEEDS DISCUSSION (1 of 1 units"), verdict
            assert "- ask `util.py:2` refuted: breaks a caller (proof: no caller reads the value" in verdict, verdict

            (run / "answers.md").write_text("- util.py `return 2`: user approved the value in the contract\n", encoding="utf-8")
            assert rc.verdict(run.name) == 0
            verdict = (run / "03-verdict.md").read_text()
            assert "Verdict: APPROVE" in verdict and "1 answered" in verdict, verdict

            # One answer closes every row on a source line: a refuted fix and a fix that no seat refuted.
            with (run / "02-review.md").open("a") as f:
                f.write("| u1 | - | util.py:2 | `return` | fix | wrong type | caller expects a string |\n")
            (run / "answers.md").write_text("- util.py `return 2`: limit: old callers go after the next deploy\n", encoding="utf-8")
            assert rc.verdict(run.name) == 0
            verdict = (run / "03-verdict.md").read_text()
            assert "Verdict: APPROVE" in verdict and "2 limit" in verdict and "refuted:" in verdict, verdict

            # A plain answer closes a refuted row even when its problem reads as an older defect (owner, 2026-12-03).
            rows(run, f"| {uid} | {', '.join(checks['rules']) or '-'} | x | `return 2` | n/a | | "
                 "the test code has no case these rules name |",
                 f"| {uid} | - | util.py:2 | `return 2` | fix | Older defect, not from this change: breaks a caller | caller expects 1 |")
            (run / "answers.md").write_text("- util.py `return 2`: user approved the value in the contract\n", encoding="utf-8")
            assert rc.verdict(run.name) == 0
            verdict = (run / "03-verdict.md").read_text()
            assert "Verdict: APPROVE" in verdict and "1 answered" in verdict, verdict
        finally:
            os.chdir(previous)
