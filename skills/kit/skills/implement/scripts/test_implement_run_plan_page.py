# Implement test: a plan in the planner's page order starts.
from test_implement_run_support import *
from test_implement_run_start import SMALL_ALIGN, approve, implement_table


def test_start_a_plan_in_the_page_order(tmp):
    """An implement plan in the planner's page order, with its steps and tables in the fold, passes plan_chart.py and starts."""
    plan = Path(tmp, "plan-page")
    plan.mkdir()
    rows = [r.split("|") for r in implement_table().splitlines()]
    table = "\n".join("|".join(r[:4] + [" Writes " if i == 0 else "---" if i == 1 else " `src/` " if "05-build" in r[1] else " none "] + r[4:])
                      for i, r in enumerate(rows)) + "\n"
    names = {r[1].strip(" `").removesuffix(".md").split(" ")[0]: r[4].strip() for r in rows[2:]}
    used = block_resolver.resolve_blocks(None, {n: b.split(", ") for n, b in names.items()}, "default",
                                         blocks_dir=SCRIPT.parents[3] / "blocks", pack=False)
    ledger = "| Block | Status | Why |\n|---|---|---|\n" + "".join(f"| {b} | Chosen | the run needs it |\n"
                                                                  for b in sorted({b for v in used.values() for b in v}))
    (plan / "plan.md").write_text(
        "# Plan: add a flag\n\nPreset: implement\n\n## What changes\n\nBefore: no flag.\nAfter: `--ids` lists ids.\n\n"
        "## The work, drawn\n\nNo picture: one flag.\n\n## Done when\n\nDone when: the flag works.\n\n- the flag lists ids\n\n"
        "Evidence:\n- a test\n\n<details>\n<summary>How it runs (for the agent)</summary>\n\n## Steps\n\n"
        "### 1 · Build it\n\nStep: `05-build`\n\n- Edit `src/a.rs:10`; test `t_flag` asserts the ids.\n- Result: one commit.\n\n"
        "### 2 · Review it\n\nStep: `06-review`\n\n- New seats review the range.\n- Result: the verdict.\n"
        f"{SMALL_ALIGN}\n## Step table\n\n{table}\n{ledger}\n</details>\n", encoding="utf-8")
    chart = subprocess.run([sys.executable, "-I", SCRIPT.parents[3] / "blocks" / "plan-chart" / "scripts" / "plan_chart.py",
                            plan / "plan.md"], capture_output=True, text=True)
    assert chart.returncode == 0, chart.stderr
    approve(plan)
    out, folder, repo, run = blocks_start(tmp, "page-order", "", None, "--plan", plan)
    assert out.returncode == 0, out.stderr
