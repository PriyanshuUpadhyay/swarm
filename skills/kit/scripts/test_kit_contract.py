"""Run: python3 test_kit_contract.py

Guard the contract between repository code (Rust/TypeScript), the Pi voice gate, and skills/kit/.
Catches broken hardcoded kit paths, silent voice-gate ENOENT drift, and any review script import
or sys.path coupling to references/step_run.py or references/step_inputs.py.
"""

from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[3]
KIT = ROOT / "skills/kit"

KIT_PATH_RE = re.compile(
    r"(?:kit/|(?<![A-Za-z0-9_./-]))((?:blocks|skills|references|presets)/[A-Za-z0-9_./-]+\.(?:md|py|sh|toml|json))"
)


def non_test_rust_lines(lines):
    """Yield (1-based line_no, line) outside #[cfg(test)] items or blocks."""
    skip_item = False
    saw_brace = False
    brace_depth = 0

    for line_no, line in enumerate(lines, 1):
        stripped = line.strip()
        if not skip_item and stripped.startswith("#[cfg(test)]"):
            skip_item = True
            saw_brace = False
            brace_depth = 0
            continue

        if skip_item:
            if not saw_brace and (stripped.startswith("#[") or not stripped):
                continue
            opens, closes = line.count("{"), line.count("}")
            if opens > 0:
                saw_brace = True
            brace_depth += opens - closes
            if (saw_brace and brace_depth <= 0) or (not saw_brace and ";" in line):
                skip_item = False
                saw_brace = False
                brace_depth = 0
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
                    rel = match.group(1)
                    if "*" in rel or "<" in rel:
                        continue
                    yield path.relative_to(ROOT), line_no, rel


def test_src_and_web_kit_paths_exist():
    found = list(hardcoded_kit_paths())
    assert found, "expected hardcoded kit paths in src/ or web/src/"
    missing = [f"{src}:{line}: skills/kit/{rel}" for src, line, rel in found if not (KIT / rel).is_file()]
    assert not missing, "hardcoded kit paths missing on disk:\n" + "\n".join(missing)


def test_non_test_rust_lines_resets_after_single_item():
    sample = [
        "#[cfg(test)]",
        "use super::*;",
        'const LIVE: &str = "blocks/run-workers/SKILL.md";',
        "#[cfg(test)]",
        "mod tests {",
        '    const FAKE: &str = "blocks/fake/SKILL.md";',
        "}",
        'const AFTER: &str = "references/fan-out.md";',
    ]
    kept = [line for _, line in non_test_rust_lines(sample)]
    assert any("run-workers" in line for line in kept)
    assert any("fan-out" in line for line in kept)
    assert not any("fake" in line for line in kept)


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
    test_non_test_rust_lines_resets_after_single_item()
    test_src_and_web_kit_paths_exist()
    test_pi_voice_gate_contract()
    test_review_scripts_do_not_depend_on_step_run_or_step_inputs()
    print("ok")
