"""The block and Writes rules of a plan: the blocks table, `conflicts`, write collisions, and the duty blocks.
plan_chart.py runs them; see its docstring for the plan format."""

import re
import sys
from pathlib import Path, PurePosixPath

KIT = Path(__file__).resolve().parents[3]
sys.path.insert(0, str(KIT / "references"))  # python3 -I does not add it
from block_resolver import read_toml, resolve_blocks  # noqa: E402
from step_brief import briefs, fences  # noqa: E402


def blocks_toml():
    return read_toml(KIT / "blocks" / "blocks.toml")


def is_duty(block):
    """A block that every plan with Writes keeps, as plan_chart.check requires: `requirements` first,
    `change-review` after a writing step, and a `voice-` part at the end."""
    return block in ("requirements", "change-review") or block.startswith("voice-")


def kit_catalog():
    """The block ids a plan or a preset may name: each kit block folder, less the base blocks that load in every step."""
    return {p.parent.name for p in (KIT / "blocks").glob("*/SKILL.md")} - set(blocks_toml().get("base", []))


def check_ledger(rows, ledger):
    """The table lists exactly the blocks the steps use, each Chosen with a Why. A block that no step uses may
    have an Offered row with a Why, so the owner can ask to add it."""
    base = set(blocks_toml().get("base", []))
    catalog = kit_catalog()
    if not ledger:
        raise SystemExit("no | Block | Status | Why | table; list each block the steps use as Chosen")
    if unknown := sorted(set(ledger) - catalog):
        raise SystemExit(f"blocks table names {unknown[0]}, which is not in the kit catalog")
    for block, (status, why) in ledger.items():
        if status not in ("Chosen", "Offered") or not why:
            raise SystemExit(f"block {block} needs Status Chosen or Offered and a Why; the table lists the blocks "
                             "the steps use, and Offered ones that no step uses")
    chosen = {b for b, (status, _) in ledger.items() if status == "Chosen"}
    selected = resolve_blocks(None, {r[0]: r[3] for r in rows}, "default", blocks_dir=KIT / "blocks", pack=False)
    used = {b for blocks in selected.values() for b in blocks} - base
    if chosen != used:
        odd = sorted(chosen ^ used)[0]
        if odd in chosen:
            raise SystemExit(f"block {odd} is Chosen but no step uses it")
        from plan_page import parents as kit_parents  # here, as plan_page is only needed for this message
        parents = kit_parents()
        via = next(((r[0], b) for r in rows for b in r[3] if odd in parents.get(b, ())), None)
        hint = (f"; step {via[0]} loads it through its parent {via[1]}, which loads all its parts "
                f"({', '.join(parents[via[1]])}); name only the parts it needs, or give each a Chosen row") if via else ""
        raise SystemExit(f"block {odd} is used by a step but not Chosen{hint}")


def conflicts(block):
    text = (KIT / "blocks" / block / "SKILL.md").read_text(encoding="utf-8")
    line = re.search(r"^  conflicts: (.*)$", text[3:].partition("\n---\n")[0], re.M)  # the frontmatter only
    return [c.strip() for c in line[1].strip("\"'").split(",") if c.strip()] if line else []


def before(uses):
    """{step: every step it reaches back to through Needs}."""
    seen = {}

    def walk(name):
        if name not in seen:
            seen[name] = set()
            for u in uses[name]:
                seen[name] |= {u} | walk(u)
        return seen[name]

    for name in uses:
        walk(name)
    return seen


def overlaps(a, b):
    """True when one path is the other or a folder that holds it, compared by path parts."""
    a, b = PurePosixPath(a).parts, PurePosixPath(b).parts
    return a[:len(b)] == b or b[:len(a)] == a


def check_writes(rows, uses, selected):
    """The Writes rules and the duty blocks of a plan with a Writes column, or SystemExit with the first defect."""
    writes = {r[0]: r[5] or [] for r in rows}
    earlier = before(uses)
    names = [r[0] for r in rows]
    for i, a in enumerate(names):
        for b in names[i + 1:]:
            if a in earlier[b] or b in earlier[a]:
                continue
            if clash := next((p for p in writes[a] for q in writes[b] if overlaps(p, q)), None):
                raise SystemExit(f"steps {a} and {b} both write {clash}; order them with Needs")
    for name in names:
        if not uses[name] and "requirements" not in selected[name]:
            raise SystemExit(f"the first step {name} has no requirements block")
        if writes[name] and not any(name in earlier[n] and "change-review" in selected[n] for n in names):
            raise SystemExit(f"step {name} writes {writes[name][0]}, and no later step has a change-review block")


def check_briefs(text, rows, uses, skip_optional=False):
    """SystemExit when a step that needs a step, that a later step needs, and that is not optional has no brief under
    `## Steps`, or a brief names no step; else the briefs by step. Research and implement plans both run it; implement may skip an optional step."""
    found = briefs(text)
    if extra := sorted(set(found) - {row[0] for row in rows}):
        raise SystemExit(f"the brief with Step: {extra[0]} names no step of the table; fix its Step line")
    used = {u for need in uses.values() for u in need}
    for name, need, *_, optional in rows:
        if need == "none" or name not in used or optional and skip_optional:
            continue  # the frame and the reply have no work to brief; implement skips its optional steps
        if name not in found:
            raise SystemExit(f'step {name} has no brief under "## Steps" (add "### N · <plain name>" with "Step: {name}")')
    return found


def check_layout(text, rows, uses):
    """SystemExit with the first gap in a research plan's page sections: briefs, seed searches, blocks, diagrams.
    `text` is plan.md without the step chart that plan_chart.py writes."""
    found = check_briefs(text, rows, uses)
    loads = resolve_blocks(None, {r[0]: r[3] for r in rows}, "default", blocks_dir=KIT / "blocks", pack=False)
    used = {u for need in uses.values() for u in need}

    for name, need, *_ in rows:
        if need == "none" or name not in used:
            continue  # the frame and the reply have no work to brief
        if name in found and "deep-search" in loads[name]:  # also through a parent such as `sources`
            seeds = re.search(r"^- Seed searches[^\n]*\n((?:  - .*\n)*)", found[name], re.M)
            if not seeds or seeds[1].count("  - ") < 2:
                raise SystemExit(f'step {name} needs "- Seed searches:" with two or more "  - " lines in its brief')

    for block in re.split(r"^(?=### )", section(text, "Known and to check") or "", flags=re.M)[1:]:
        if block.startswith("### Block") and "\nSo in this plan:" not in block:
            raise SystemExit(f'building block "{block.splitlines()[0][4:]}" has no "So in this plan:" line')

    lines = text.split("\n")
    for lang, i, fence in fences(text):
        if lang != "mermaid":
            continue  # a fence inside another fence is quoted text, as the page shows it
        first = (fence.splitlines() or ["(empty)"])[0]
        if not any("Answers:" in l for l in lines[max(0, i - 3):i]):
            raise SystemExit(f"the diagram that starts `{first}` has no Answers: line over it")
        if (count := nodes(fence)) > 10:
            raise SystemExit(f"the diagram that starts `{first}` has {count} nodes; split it to 10 or fewer")


def check_page(text):
    """SystemExit when plan.md lacks what the owner judges: `## What changes` (`## What you will get` for research), and
    under `## The work, drawn` a picture of at most 6 boxes or a `No picture: <reason>` line. `text` is plan.md without
    the step chart that plan_chart.py writes."""
    if section(text, "What changes") is None and section(text, "What you will get") is None:
        raise SystemExit('plan.md has no "## What changes" section ("## What you will get" for research); '
                         "show one concrete case, before and after")
    if (part := section(text, "The work, drawn")) is None:
        raise SystemExit('plan.md has no "## The work, drawn" section; draw the subject there, or write "No picture: <reason>"')

    drawn = [(lang, body) for lang, _, body in fences(part) if lang in ("mermaid", "html")]
    if not drawn and not re.search(r"^No picture: \S", part, re.M):
        raise SystemExit('"## The work, drawn" has no picture and no "No picture: <reason>" line')
    for lang, body in drawn:
        if lang == "mermaid" and (count := nodes(body)) > 6:  # nodes() reads only Mermaid, so an html picture has no count
            raise SystemExit(f"the picture of the work has {count} boxes; keep it to 6 or fewer")


def headings(text):
    """(line index, name) of each `## ` heading outside a fence, with the space after the name stripped. A fenced
    `## ` line is quoted text, as the page shows it, so no section starts or ends there."""
    fenced = {j for _, i, body in fences(text) for j in range(i, i + body.count("\n") + 2)}  # the opening line and the body
    return [(i, line[3:].strip()) for i, line in enumerate(text.split("\n")) if line.startswith("## ") and i not in fenced]


def section(text, heading):
    """The text of the `## <heading>` section up to the next heading, or None."""
    lines, heads = text.split("\n"), headings(text)
    if (at := next((i for i, name in heads if name == heading), None)) is None:
        return None
    return "\n".join(lines[at + 1:next((i for i, _ in heads if i > at), len(lines))])


def nodes(fence):
    """The node count of a Mermaid diagram: participants, or ids defined with a label."""
    # ponytail: counts ids given a label only; a node that is never given a label is missed.
    fence = re.sub(r"^\s*%%.*$", "", fence, flags=re.M)  # a comment line
    if re.search(r"^\s*sequenceDiagram\b", fence, re.M):
        return len(re.findall(r"^\s*(?:participant|actor)\s", fence, re.M))
    if re.search(r"^\s*classDiagram\b", fence, re.M):
        return len(set(re.findall(r"^\s*class\s+([\w`]+)", fence, re.M)))
    text = re.sub(r'"[^"]*"', '""', re.sub(r"^\s*(?:subgraph|style|classDef|class|click|linkStyle) .*$", "", fence, flags=re.M))
    text = re.sub(r"\|[^|\n]*\||(?<![-=.])(?:--|==|-\.)\s[^\n]*?(?=-->|==>|\.->|--[ox]|---|===|\.-)", "", text)  # edge labels
    # Each match takes its whole label, so a word inside a label is never read as an id.
    found = re.findall(r"(?<![\w-])([A-Za-z_]\w*)\s*(?:\[[^\]]*\]|\([^)]*\)+|\{[^}]*\}+)", text)
    return len(set(found))
