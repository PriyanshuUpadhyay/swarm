"""Run: python3 test_kit_contract.py

Guard the contract between repository code (Rust/TypeScript), the Pi voice gate, and skills/kit/.
Catches broken hardcoded kit paths, silent voice-gate ENOENT drift, and review script coupling to
references/step_run.py or references/step_inputs.py.
"""

from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[3]
KIT = ROOT / "skills/kit"

KIT_PATH_RE = re.compile(
    r"(?:kit/|(?<![A-Za-z0-9_./-]))((?:blocks|skills|references|presets)/[A-Za-z0-9_./-]+\.(?:md|py|sh|toml|json))"
)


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
            in_cfg_test = False
            for line_no, line in enumerate(path.read_text(encoding="utf-8").splitlines(), 1):
                if path.suffix == ".rs" and line.strip().startswith("#[cfg(test)]"):
                    in_cfg_test = True
                if in_cfg_test:
                    continue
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


def test_pi_voice_gate_contract():
    gate = (ROOT / "src/bus/pi_voice_gate.ts").read_text(encoding="utf-8")
    # pi_voice_gate.ts reads blocks/voice-review/SKILL.md inside try/catch and extracts `Read \`...\``.
    assert 'blocks/voice-review/SKILL.md' in gate, "pi_voice_gate.ts no longer names blocks/voice-review/SKILL.md"
    voice_review = (KIT / "blocks/voice-review/SKILL.md").read_text(encoding="utf-8")
    match = re.search(r"Read `([^`]+)`", voice_review)
    assert match, "blocks/voice-review/SKILL.md must contain `Read \\`<path>\\`` for pi_voice_gate.ts"
    # Verify the voice blocks named in pi_voice_gate.ts exist and match `^voice[^/]*/SKILL.md$`.
    for block in ("voice-pr", "voice-review", "voice-reply"):
        target = KIT / "blocks" / block / "SKILL.md"
        assert target.is_file(), f"missing voice block required by pi_voice_gate.ts: {target}"
        assert re.fullmatch(r"voice[^/]*/SKILL\.md", f"{block}/SKILL.md")


def test_review_scripts_do_not_depend_on_step_run_or_step_inputs():
    review_dir = KIT / "skills/code-review/scripts"
    for name in ("review_check.py", "review_check_start.py", "review_check_build.py", "review_check_verdict.py", "review_walk.py"):
        text = (review_dir / name).read_text(encoding="utf-8")
        assert not re.search(r"\bimport\s+(step_run|step_inputs)\b", text), f"{name} still imports step_run/step_inputs"
        assert 'parents[3] / "references"' not in text, f"{name} still adds references/ to sys.path"


if __name__ == "__main__":
    test_src_and_web_kit_paths_exist()
    test_pi_voice_gate_contract()
    test_review_scripts_do_not_depend_on_step_run_or_step_inputs()
    print("ok")
