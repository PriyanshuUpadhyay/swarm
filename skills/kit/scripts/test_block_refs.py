"""Run: python3 test_block_refs.py

Every block id and skill reference path that a kit file names resolves on disk, so a rename cannot
leave a caller pointing at nothing. It checks `blocks/<id>/` paths, `block:<id>` names, and
`skills/<skill>/references/<file>` paths across kit Markdown, Python, and JSON files.
"""
import re
from pathlib import Path

KIT = Path(__file__).resolve().parents[1]
BLOCKS = KIT / "blocks"


def refs(text):
    for n, line in enumerate(text.splitlines(), 1):
        for id in re.findall(r"(?<![\w.-])blocks/([a-z0-9][a-z0-9-]*)/", line):
            yield n, "block", id
        for id in re.findall(r"\bblock:([a-z0-9][a-z0-9-]*)", line):
            yield n, "block", id
        for rel in re.findall(r"(?<![\w.-])(skills/[a-z0-9-]+/references/[a-z0-9_.-]+\.md)", line):
            yield n, "ref", rel


def test_every_named_block_and_ref_exists():
    known = {p.name for p in BLOCKS.iterdir() if (p / "SKILL.md").is_file()}
    bad = []
    for path in sorted(KIT.rglob("*")):
        if path.suffix not in (".md", ".py", ".json") or {"vendor", "__pycache__", "evals"} & set(path.parts):
            continue
        if path.name.startswith("test_") and path.parent.parent.parent != BLOCKS:
            continue  # tests outside blocks/ name made-up blocks on purpose
        for n, kind, target in refs(path.read_text(encoding="utf-8")):
            if kind == "block" and target not in known:
                bad.append(f"{path.relative_to(KIT)}:{n}: block {target}")
            elif kind == "ref" and not (KIT / target).is_file():
                bad.append(f"{path.relative_to(KIT)}:{n}: missing {target}")
    assert not bad, "names a block or skill reference that does not exist:\n" + "\n".join(bad)


def test_the_scan_sees_each_form():
    text = ("see blocks/gone-a/SKILL.md\n"
            "- build: block:gone-b\n"
            "see skills/implement/references/gone-c.md\n")
    assert [(kind, target) for _, kind, target in refs(text)] == [
        ("block", "gone-a"),
        ("block", "gone-b"),
        ("ref", "skills/implement/references/gone-c.md"),
    ]


if __name__ == "__main__":
    test_the_scan_sees_each_form()
    test_every_named_block_and_ref_exists()
    print("ok")
