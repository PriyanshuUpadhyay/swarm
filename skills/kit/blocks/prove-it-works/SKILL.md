---
name: prove-it-works
description: "Prove a change on the real thing with a check, its command, and output. Use when you test a change, judge a worker's result, or say done."
license: MIT
---

# Prove it works

## Rules

- **Check the real thing.** A build, lint, file timestamp, cached screenshot, success message, or worker summary is a proxy, not proof. For file outputs, open and read the saved values; for worker results, verify the diff, file, or running behavior directly. For research source checks, see `skills/research/references/sources.md`.
- **Define expected outcomes first** from the requested behavior, repo contracts, and applicable standards — never from the implementation you are testing.
- **When to add a test** (and what makes a test bad) is owned by `skills/tdd/SKILL.md` (ADR 0178). Write no test it calls bad, even when the rule below allows one.
- **The test rule (ADR 0134)** — applies to every test written or requested in review:
  1. Write one test per behavior on its main path through its public entry point (CLI, HTTP route, or public function).
  2. Add a failure test only for a real user bug or a guard on auth, data loss, trust boundary, or owner gate; speculative inputs get a note, not a test.
  3. Assert public outcomes (exit code, verdict, file state, user-visible result) so internal refactors keep tests green. Mock only system boundaries (network, clock, paid API); control clocks/randomness for stability.
  4. Extend an existing test for a new case; test at one layer so two tests do not duplicate one check.
  5. Keep real waits `<= 1s`, set explicit deadlines, and assert the deadline outcome rather than elapsed time.
  6. Never edit or delete a test just to make a change pass; stop and report the contract conflict.
- **Pick the check by layer:** logic/bug -> red/green test (fails before, passes after); UI -> screenshot loop plus runnable checks (overflow, contrast, lag; report visual taste as "awaiting the user's review"); unclear idea -> throwaway prototype. Run the smallest check after each change and prefer rerunnable scripts over one-time looks. When a check fails, suspect the observation first, then the system.
- **Filters, selectors, and review rules:** keep a small fixed case set before changing one (at least one expected match and one near-miss exclusion) and run it on old and new versions. For skill or model-route behavior changes, use `skills/skill-eval/SKILL.md`.
- **Proof script (`python3 <kit>/blocks/prove-it-works/scripts/proof.py`):**
  - `tests <runner-result> --code <source-and-test-paths>`: backs a "tests ran" claim with parsed counts and freshness (keep runner logs/caches outside `--code`; build/lint checks stay build proof only).
  - `canary <clean.xml> <canary.xml> --code <paths> --canary-code <scratch-paths>`: for refactors/ports/upgrades, break one changed executable line in scratch and confirm tests fail (proves a test can fail, not full coverage).
  - `compare <expected> <actual> -- <comparator> {expected} {actual}`: for golden comparisons, enforces the one-byte self-check and keeps the golden intact; record masks/tolerances as limits.
- **Proof ladder** — rank each claim and mark anything below step 4 as unproven:
  1. Assertion only (worthless alone)
  2. Cited real `file:line` or library source
  3. Step-by-step reasoning that the bad case cannot happen
  4. Executed script or test calling real code that fails loudly when wrong
  5. Exercised on the real surface (running app, CLI, or pane)

## Example

Initial state: parser must reject an empty phone number (`parse_phone("")` -> `EmptyPhone`).
Action: add case to `tests/test_parse.py`, run `pytest tests/test_parse.py -q` (`1 failed`), implement fix, rerun (`1 passed`).
Result: `pytest tests/test_parse.py -q -> 1 failed` then `-> 1 passed` (ladder step 4). Claiming "returns early on empty string" alone is step 3 (unproven).

## Proof script tests

Run `python3 <kit>/blocks/prove-it-works/scripts/proof.py --help` and `test_proof.py` to test the helper itself.
