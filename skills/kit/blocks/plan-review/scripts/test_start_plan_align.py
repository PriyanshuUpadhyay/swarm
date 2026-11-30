"""Align owner-gate cases; test_start_plan.py runs them."""
import tempfile
from pathlib import Path

ALIGN = """## Playback

Goal: reject an empty name.
Built: a required-name error.
Not built: changes to saved names.
Acceptance: submit an empty name; see a required-name error.

## Align

| Required answer | Answer | Owner message |
|---|---|---|
| A1: empty input | Reject it (recommendation accepted by yes). | chat message 12 |
| A2: maximum length | none | chat message 12 |
| Acceptance | Start with an empty name; submit it; see a required-name error. | chat message 13 |
| Not built | Do not change saved names. | chat message 13 |
| Playback | Reject an empty name; the user sees a required-name error. | chat message 13 |

"""

WORDS = "Approve this plan now"


def write_plan(run, text, in_words):
    """Write plan.md; with in_words, add the Auto approval line and owner.txt. Return the start arguments."""
    if in_words:
        text = text.replace("Done when:", f'Auto approval: "{WORDS}"\n\nDone when:')
        (run / "owner.txt").write_text(WORDS, encoding="utf-8")
    (run / "plan.md").write_text(text, encoding="utf-8")
    return ["--auto", run / "owner.txt"] if in_words else []


def test_answered_align_starts_after_approval(plan, approve, start):
    with tempfile.TemporaryDirectory() as folder:
        run = Path(folder)
        (run / "plan.md").write_text(plan + "\n" + ALIGN, encoding="utf-8")
        approve(run)
        out = start(run)
        assert out.returncode == 0, out.stderr
        assert (run / "01-reply.md").read_text().startswith("Status: open\n")
    for label in ("`Playback`", "**Playback**"):
        with tempfile.TemporaryDirectory() as folder:
            run = Path(folder)
            (run / "plan.md").write_text(plan + "\n" + ALIGN.replace("| Playback |", f"| {label} |"), encoding="utf-8")
            approve(run)
            out = start(run)
            assert out.returncode == 0, (label, out.stderr)

    with tempfile.TemporaryDirectory() as folder:
        run = Path(folder)
        (run / "plan.md").write_text(plan + "\n" + ALIGN.replace("Acceptance:", "Answers:"), encoding="utf-8")
        approve(run)
        out = start(run)
        assert out.returncode == 0, out.stderr


def test_unanswered_align_refuses_before_writing(plan, approve, start):
    for answer, source in (("", "chat message 12"), ("skipped", "chat message 12"), ("Reject it.", ""), ("Reject it.", "none")):
        for in_words in (False, True):
            with tempfile.TemporaryDirectory() as folder:
                run = Path(folder)
                align = ALIGN.replace("Reject it (recommendation accepted by yes).", answer).replace("chat message 12", source)
                args = write_plan(run, plan + "\n" + align, in_words)
                approve(run)
                rounds = list((run / "plan-review").iterdir())
                out = start(run, *args)
                assert out.returncode == 1, (answer, source, out.stdout, out.stderr)
                assert not (run / "01-reply.md").exists()
                assert list((run / "plan-review").iterdir()) == rounds


def test_align_without_playback_refuses_before_writing(plan, approve, start):
    for in_words in (False, True):
        with tempfile.TemporaryDirectory() as folder:
            run = Path(folder)
            align = "".join(line for line in ALIGN.splitlines(True) if not line.startswith("| Playback"))
            args = write_plan(run, plan + "\n" + align, in_words)
            approve(run)
            rounds = list((run / "plan-review").iterdir())
            out = start(run, *args)

            assert out.returncode == 1, (in_words, out.stdout, out.stderr)
            assert "plan.md Align has no Playback row" in out.stderr, out.stderr
            assert not (run / "01-reply.md").exists()
            assert list((run / "plan-review").iterdir()) == rounds

    with tempfile.TemporaryDirectory() as folder:
        run = Path(folder)
        (run / "plan.md").write_text(plan + "\n" + ALIGN.replace("## Playback", "## Summary"), encoding="utf-8")

        approve(run)

        out = start(run)

        assert out.returncode == 1, (out.stdout, out.stderr)
        assert "plan.md has no ## Playback section" in out.stderr, out.stderr
        assert not (run / "01-reply.md").exists()

    with tempfile.TemporaryDirectory() as folder:
        run = Path(folder)
        (run / "plan.md").write_text(plan + "\n" + ALIGN.replace("Goal: reject an empty name.\n", ""), encoding="utf-8")

        approve(run)

        out = start(run)

        assert out.returncode == 1, (out.stdout, out.stderr)
        assert "plan.md ## Playback has no Goal: line" in out.stderr, out.stderr
        assert not (run / "01-reply.md").exists()

    for label, text, message in (
        ("tbd goal", ALIGN.replace("Goal: reject an empty name.", "Goal: tbd"), "## Playback Goal: is blank or unresolved"),
        ("placeholder goal", ALIGN.replace("Goal: reject an empty name.", "Goal: <the problem and the result>"),
         "## Playback Goal: is blank or unresolved"),
        ("no acceptance", ALIGN.replace("Acceptance: submit an empty name; see a required-name error.\n", ""),
         "plan.md ## Playback has no Acceptance: line"),
    ):
        with tempfile.TemporaryDirectory() as folder:
            run = Path(folder)
            (run / "plan.md").write_text(plan + "\n" + text, encoding="utf-8")
            approve(run)
            out = start(run)
            assert out.returncode == 1, (label, out.stdout, out.stderr)
            assert message in out.stderr, (label, out.stderr)
            assert not (run / "01-reply.md").exists()


def test_every_plan_needs_an_align_section(plan, approve, start, small):
    with tempfile.TemporaryDirectory() as folder:
        run = Path(folder)
        (run / "plan.md").write_text(plan, encoding="utf-8")

        approve(run)

        out = start(run)

        assert out.returncode == 1, (out.stdout, out.stderr)
        assert "plan.md has no ## Align section" in out.stderr, out.stderr
        assert not (run / "01-reply.md").exists()

    with tempfile.TemporaryDirectory() as folder:
        run = Path(folder)
        (run / "plan.md").write_text(plan + small, encoding="utf-8")

        approve(run)

        out = start(run)

        assert out.returncode == 0, out.stderr
        assert (run / "01-reply.md").exists()

    refused = {
        "Result:": small.replace("Acceptance:", "Result:"),
        "a fourth line": small + "Extra: one more line\n",
        "tbd": small.replace("Acceptance: y", "Acceptance: tbd"),
    }
    for label, text in refused.items():
        with tempfile.TemporaryDirectory() as folder:
            run = Path(folder)
            (run / "plan.md").write_text(plan + text, encoding="utf-8")

            approve(run)

            out = start(run)

            assert out.returncode == 1, (label, out.stdout, out.stderr)
            assert ("Acceptance: is blank or unresolved" if label == "tbd" else "needs one table") in out.stderr, (label, out.stderr)
            assert not (run / "01-reply.md").exists()
