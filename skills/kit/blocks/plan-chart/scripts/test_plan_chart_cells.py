"""Run: python3 test_plan_chart_cells.py. Plan check cases for Block cells and step briefs; the shared fixtures
live in test_plan_chart.py."""
import subprocess
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))  # python3 -I does not add it
from test_plan_chart import PAGE, PLAN, chart, ledger  # noqa: E402
import block_resolver  # noqa: E402
import plan_chart  # noqa: E402


def test_a_parent_in_a_block_cell_names_the_step_and_the_parent():
    """A parent id in a Block cell loads all its parts; the error says which step and parent pulled a part in."""
    text = PLAN.replace("| change-review, voice-reply |", "| change-review, voice-reply, voice |")
    out, folder = chart(text)
    assert out.returncode == 1 and "block voice-pr is used by a step but not Chosen" in out.stderr, out
    assert "step 05-reply loads it through its parent voice, which loads all its parts" in out.stderr, out.stderr
    assert not (folder / "plan.html").exists()


def test_an_implement_plan_needs_a_brief_for_each_middle_step():
    """An implement plan gives a brief to each step that is not optional, first, or last, as research does."""
    table = """| File | Needs | Holds | Writes | Block | Why |
|---|---|---|---|---|---|
| 01-frame | none | the claims | none | requirements | the claims say when it is done |
| 02-design (optional) | frame | skipped | none | decision-with-default | no UI |
| 03-build | frame, design | the commits | `src/` | checked-units | small checked units |
| 04-review | build | the verdict | none | change-review | new seats judge the commits |
| 05-close | review | the reply | none | done-when-evidence, voice-reply | the owner reads the result |
"""
    chosen = ["requirements", "decision-with-default", "checked-units", "change-review", "done-when-evidence",
              "voice", "voice-reply"]
    head = "# Plan: add a flag\n\nPreset: implement\n\n" + PAGE + "Done when: the flag works.\n\n- the flag lists ids\n\nEvidence:\n- a test\n\n"
    brief = "## Steps\n\n### 1 · Build it\n\nStep: `03-build`\n\n- Edit `src/a.rs:10`; test `t_flag` asserts the ids.\n- Result: one commit.\n\n"

    out, folder = chart(head + table + ledger(chosen))
    assert out.returncode == 1 and 'step 03-build has no brief under "## Steps"' in out.stderr, out

    review = "### 2 · Review it\n\nStep: `04-review`\n\n- New seats review the range.\n- Result: the verdict.\n\n"
    out, folder = chart(head + brief + review + table + ledger(chosen))
    assert out.returncode == 0, out.stderr


def test_seed_searches_skip_the_frame_and_an_unused_step():
    """The seed-search check skips a step that needs none or that no step uses, as before check_briefs."""
    import plan_rules
    text = ("## Steps\n\n### 1 · Web\n\nStep: `02-web`\n\n- Seed searches:\n  - `a b`\n  - `c d`\n- Result: rows.\n\n"
            "### 2 · Extra\n\nStep: `03-extra`\n\n- Result: more rows.\n")
    rows = [("01-frame", "none", "q", ["requirements"], "w", "none", False),
            ("02-web", "frame", "r", ["deep-search"], "w", "none", False),
            ("03-extra", "web", "r", ["deep-search"], "w", "none", False)]
    plan_rules.check_layout(text, rows, {"01-frame": [], "02-web": ["01-frame"], "03-extra": ["02-web"]})


def test_page_check_takes_a_loose_heading_and_an_html_picture():
    """A `## The work, drawn` heading with trailing space, and an html picture with many words, pass the page check."""
    import plan_rules
    html = "```html\n" + "".join(f"<p>step{i} (x)</p>\n" for i in range(8)) + "```"
    plan_rules.check_page("## What changes\n\nBefore: a.\n\n## The work, drawn \r\n\n" + html + "\n")


def test_the_page_check_skips_a_chat_preset_and_an_old_charted_plan():
    """A plan equal to a `Stop: chat` preset, and a plan charted before Approve allows existed, pass with no page sections."""
    table = "\n".join(l for l in (plan_chart.KIT / "skills/council/SKILL.md").read_text(encoding="utf-8")
                      .split("## Preset\n", 1)[1].splitlines() if l.startswith("|")) + "\n"
    used = block_resolver.resolve_blocks(None, {r[0]: r[3] for r in plan_chart.read_plan(None, table)[2]}, "default",
                                         blocks_dir=plan_chart.KIT / "blocks", pack=False)
    council = "# Plan: ask\n\nPreset: council\n\nDone when: a verdict.\n\n- a verdict\n\nEvidence:\n- the log\n\n" + table
    out, _ = chart(council + ledger(sorted({b for v in used.values() for b in v})))
    assert out.returncode == 0, out.stderr

    old = PLAN.split("## What changes")[0] + f"{plan_chart.START}\n{plan_chart.END}\n\nDone when" + PLAN.split("\nDone when", 1)[1]
    out, folder = chart(old)  # only an amend skips the check, so chart markers alone do not
    assert out.returncode == 1 and 'no "## What changes"' in out.stderr, out.stderr
    fresh = folder / "fresh.md"  # and an amend needs the chart markers, so a first chart is checked
    fresh.write_text(old.replace(f"{plan_chart.START}\n{plan_chart.END}\n", ""), encoding="utf-8")
    out = subprocess.run([sys.executable, "-I", plan_chart.__file__, "--amend", fresh], capture_output=True, text=True)
    assert out.returncode == 1 and 'no "## What changes"' in out.stderr, out.stderr
    out = subprocess.run([sys.executable, "-I", plan_chart.__file__, "--amend", folder / "plan.md"], capture_output=True, text=True)
    assert out.returncode == 0 and "Approve allows" not in (folder / "plan.md").read_text(encoding="utf-8"), out.stderr


def test_approve_allows_sits_above_done_when_and_is_the_script_s_own():
    """The section goes above `## Done when`; a hand-written one, or a lone marker, stops the script."""
    out, folder = chart(PLAN.replace("\nDone when:", "\n## Done when\n\nDone when:", 1))
    md = (folder / "plan.md").read_text(encoding="utf-8")
    assert out.returncode == 0 and md.index("## Approve allows\n\n<!--") < md.index("## Done when"), out.stderr

    (folder / "plan.md").write_text(md.replace(plan_chart.ALLOWS_START, "- 04-build may push.\n" + plan_chart.ALLOWS_START), encoding="utf-8")
    again = subprocess.run([sys.executable, "-I", plan_chart.__file__, folder / "plan.md"], capture_output=True, text=True)
    assert again.returncode == 0 and (folder / "plan.md").read_text(encoding="utf-8") == md, "a line added by hand goes"

    quoted = PLAN.replace("\nDone when:", "\n```md\n## Done when\n## Approve allows\n```\n\n## Done when\n\nDone when:", 1)
    out, folder = chart(quoted)  # a quoted heading is not a section, so the second run takes the first run's output
    again = subprocess.run([sys.executable, "-I", plan_chart.__file__, folder / "plan.md"], capture_output=True, text=True)
    assert out.returncode == again.returncode == 0, out.stderr + again.stderr
    md = (folder / "plan.md").read_text(encoding="utf-8")

    # The markers must sit in the section: here the heading moves under the real `## Done when`, then between the markers.
    moved = md.replace(f"## Approve allows\n\n{plan_chart.ALLOWS_START}", plan_chart.ALLOWS_START)
    at = moved.rindex("\n## Done when\n") + len("\n## Done when\n")
    moved = moved[:at] + "\n## Approve allows\n" + moved[at:]
    inside = md.replace(f"## Approve allows\n\n{plan_chart.ALLOWS_START}", f"{plan_chart.ALLOWS_START}\n## Approve allows")
    for text in (PLAN + "\n## Approve allows\n\n- all\n", PLAN + f"\n{plan_chart.ALLOWS_START}\n", moved, inside):
        out, _ = chart(text)
        assert out.returncode == 1 and "writes `## Approve allows` and its markers" in out.stderr, out.stderr


if __name__ == "__main__":
    for name, test in list(globals().items()):
        if name.startswith("test_"):
            test()
    print("ok")
