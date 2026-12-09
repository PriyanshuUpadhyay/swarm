"""Run: python3 test_kit_contract.py

Guard the contract between repository code (Rust/TypeScript), the Pi voice gate, and skills/kit/.
Catches broken hardcoded kit paths, silent voice-gate ENOENT drift, and any review script import
or sys.path coupling to references/step_run.py or references/step_inputs.py.
"""

from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[3]
KIT = ROOT / "skills/kit"

KIT_DIRS = "|".join(re.escape(p.name) for p in sorted(KIT.iterdir()) if p.is_dir())
KIT_PATH_RE = re.compile(
    rf"(?:skills/kit/|kit/)((?:{KIT_DIRS})/[A-Za-z0-9_./-]+\.(?:md|py|sh|toml|json))"
    r"|(?<![A-Za-z0-9_./-])((?:blocks|skills|references|presets)/[A-Za-z0-9_./-]+\.(?:md|py|sh|toml|json))"
)

ITEM_KEYWORDS = {
    "async",
    "const",
    "enum",
    "extern",
    "fn",
    "impl",
    "macro_rules",
    "mod",
    "static",
    "struct",
    "trait",
    "type",
    "unsafe",
    "use",
}


def strip_rust_lines(lines):
    """Strip Rust comments and string/char literals across lines so syntax scanning sees code only."""
    block_depth = 0
    in_string = False
    raw_hashes = None

    for line in lines:
        out = []
        i, n = 0, len(line)

        while i < n:
            if block_depth > 0:
                if line[i : i + 2] == "/*":
                    block_depth += 1
                    i += 2
                elif line[i : i + 2] == "*/":
                    block_depth -= 1
                    i += 2
                else:
                    i += 1
                continue

            if raw_hashes is not None:
                closing = '"' + "#" * raw_hashes
                end = line.find(closing, i)
                if end == -1:
                    break
                i = end + len(closing)
                raw_hashes = None
                continue

            if in_string:
                if line[i] == "\\" and i + 1 < n:
                    i += 2
                elif line[i] == '"':
                    in_string = False
                    i += 1
                else:
                    i += 1
                continue

            ch = line[i]
            if line[i : i + 2] == "//":
                break

            if line[i : i + 2] == "/*":
                block_depth = 1
                i += 2
                continue

            raw_match = re.match(r"b?r(#*)\"", line[i:]) if ch in ("r", "b") else None
            if raw_match and (i == 0 or not (line[i - 1].isalnum() or line[i - 1] == "_")):
                raw_hashes = len(raw_match.group(1))
                i += raw_match.end()
                continue

            if ch == '"':
                in_string = True
                i += 1
                continue

            if ch == "'" and i + 1 < n:
                if line[i + 1] == "\\":
                    end = line.find("'", i + 2)
                    if end != -1:
                        i = end + 1
                        continue
                elif i + 2 < n and line[i + 2] == "'":
                    i += 3
                    continue

            out.append(ch)
            i += 1

        yield "".join(out)


def is_item_start(stripped):
    """True when a stripped Rust line starts an item rather than a struct field or enum variant."""
    rest = re.sub(r"^pub(?:\([^)]*\))?\s+", "", stripped)
    match = re.match(r"([A-Za-z_][A-Za-z0-9_]*)", rest)
    return bool(match and match.group(1) in ITEM_KEYWORDS)


def non_test_rust_lines(lines):
    """Yield (1-based line_no, line) outside #[cfg(test)] items, blocks, or struct fields."""
    skip_item = False
    is_field = None
    saw_brace = False
    brace_depth = 0
    paren_depth = 0
    bracket_depth = 0
    angle_depth = 0

    for line_no, (line, code) in enumerate(zip(lines, strip_rust_lines(lines)), 1):
        stripped = code.strip()
        if not skip_item and stripped.startswith("#[cfg(test)]"):
            skip_item = True
            is_field = None
            saw_brace = False
            brace_depth = paren_depth = bracket_depth = angle_depth = 0
            tail = stripped.removeprefix("#[cfg(test)]").strip()
            if not tail:
                continue
            code = tail
            stripped = tail

        if skip_item:
            if not saw_brace and is_field is None and (stripped.startswith("#[") or not stripped):
                continue
            if is_field is None:
                is_field = not is_item_start(stripped)

            for ch in code:
                if ch == "{":
                    saw_brace = True
                    brace_depth += 1
                elif ch == "}":
                    brace_depth -= 1
                elif ch == "(":
                    paren_depth += 1
                elif ch == ")":
                    paren_depth = max(0, paren_depth - 1)
                elif ch == "[":
                    bracket_depth += 1
                elif ch == "]":
                    bracket_depth = max(0, bracket_depth - 1)
                elif ch == "<" and is_field:
                    angle_depth += 1
                elif ch == ">" and is_field:
                    angle_depth = max(0, angle_depth - 1)

                at_top = paren_depth == 0 and bracket_depth == 0 and angle_depth == 0
                if (saw_brace and brace_depth <= 0) or (not saw_brace and at_top and (ch == ";" or (is_field and ch == ","))):
                    skip_item = False
                    is_field = None
                    saw_brace = False
                    brace_depth = paren_depth = bracket_depth = angle_depth = 0
                    break
            continue

        yield line_no, line


def hardcoded_kit_paths():
    """Yield (source_path, line_no, rel_kit_path) for literal kit paths in src/ and web/src/."""
    for base in (ROOT / "src", ROOT / "web/src"):
        if not base.exists():
            continue

        for path in sorted(base.rglob("*")):
            if path.suffix not in (".rs", ".ts", ".tsx") or not path.is_file():
                continue
            if path.name == "tests.rs" or path.name.endswith("_tests.rs"):
                continue

            lines = path.read_text(encoding="utf-8").splitlines()
            scanned = non_test_rust_lines(lines) if path.suffix == ".rs" else enumerate(lines, 1)

            for line_no, line in scanned:
                for match in KIT_PATH_RE.finditer(line):
                    rel = match.group(1) or match.group(2)
                    yield path.relative_to(ROOT), line_no, rel


def test_src_and_web_kit_paths_exist():
    found = list(hardcoded_kit_paths())
    assert found, "expected hardcoded kit paths in src/ or web/src/"
    missing = [f"{src}:{line}: skills/kit/{rel}" for src, line, rel in found if not (KIT / rel).is_file()]
    assert not missing, "hardcoded kit paths missing on disk:\n" + "\n".join(missing)


def test_non_test_rust_lines_handles_edge_cases():
    sample = [
        "#[cfg(test)]",
        "use super::*;",
        'const LIVE: &str = "blocks/run-workers/SKILL.md";',
        "struct S {",
        "    #[cfg(test)]",
        "    clock: Option<Result<u8, ()>>,",
        '    live_field: &str, // "blocks/run-workers/SKILL.md"',
        "}",
        "#[cfg(test)]",
        "// helper; comment must not end skip",
        "fn helper(",
        "    a: [u8; 4],",
        ") {",
        "    const C: char = '\\u{1F600}';",
        '    const RAW: &str = r#"a"b{"#;',
        '    const MULTI: &str = "line1',
        '        { line2"; /* { */',
        '    const FAKE: &str = "blocks/fake/SKILL.md";',
        "}",
        '#[cfg(test)] mod one_line { const INLINE_FAKE: &str = "blocks/inline/SKILL.md"; }',
        'const AFTER: &str = "references/fan-out.md";',
    ]

    kept = [line for _, line in non_test_rust_lines(sample)]
    assert any("run-workers" in line for line in kept)
    assert any("live_field" in line for line in kept)
    assert any("fan-out" in line for line in kept)
    assert not any("fake" in line or "inline" in line or "clock:" in line for line in kept)

    serve_lines = (ROOT / "src/serve.rs").read_text(encoding="utf-8").splitlines()
    serve_kept = [line for _, line in non_test_rust_lines(serve_lines)]
    assert any("port: u16," in line for line in serve_kept), "field-level #[cfg(test)] swallowed live src/serve.rs fields"


def test_kit_path_regex_strips_prefix():
    sample = '"skills/kit/blocks/x/SKILL.md" "kit/contracts/a.json"'
    found = [m.group(1) or m.group(2) for m in KIT_PATH_RE.finditer(sample)]
    assert found == ["blocks/x/SKILL.md", "contracts/a.json"]


def test_pi_voice_gate_contract():
    gate = (ROOT / "src/bus/pi_voice_gate.ts").read_text(encoding="utf-8")
    assert "blocks/voice-review/SKILL.md" in gate, "pi_voice_gate.ts no longer names blocks/voice-review/SKILL.md"

    voice_review = (KIT / "blocks/voice-review/SKILL.md").read_text(encoding="utf-8")
    match = re.search(r"Read `([^`]+)`", voice_review)
    assert match and "/" in match.group(1), "blocks/voice-review/SKILL.md must start with `Read \\`<path>\\``"

    pattern_match = re.search(r"isVoiceBlock[^\n]*\n[^\n]*/(\^[^\n]+?\$)/", gate)
    assert pattern_match, "could not extract isVoiceBlock regex from pi_voice_gate.ts"
    gate_regex = re.compile(pattern_match.group(1).replace(r"\/", "/"))

    named_blocks = sorted(set(re.findall(r"\bvoice-[a-z0-9-]+\b", gate)))
    assert named_blocks, "no voice-* block names found in pi_voice_gate.ts"
    for block in named_blocks:
        target = KIT / "blocks" / block / "SKILL.md"
        assert target.is_file(), f"missing voice block named in pi_voice_gate.ts: {target}"
        assert gate_regex.fullmatch(f"{block}/SKILL.md"), f"{block} does not match pi_voice_gate.ts regex"


def test_review_scripts_do_not_depend_on_step_run_or_step_inputs():
    review_dir = KIT / "skills/code-review/scripts"
    scripts = sorted(review_dir.glob("review_*.py"))
    assert scripts, "expected review_*.py scripts"

    for path in scripts:
        text = path.read_text(encoding="utf-8")
        for line_no, line in enumerate(text.splitlines(), 1):
            stripped = line.strip()
            if stripped.startswith(("import ", "from ")) and re.search(r"\b(step_run|step_inputs)\b", stripped):
                raise AssertionError(f"{path.name}:{line_no} imports step_run/step_inputs: {stripped}")
            if "sys.path" in stripped and "references" in stripped:
                raise AssertionError(f"{path.name}:{line_no} adds references/ to sys.path: {stripped}")


if __name__ == "__main__":
    test_non_test_rust_lines_handles_edge_cases()
    test_kit_path_regex_strips_prefix()
    test_src_and_web_kit_paths_exist()
    test_pi_voice_gate_contract()
    test_review_scripts_do_not_depend_on_step_run_or_step_inputs()
    print("ok")
