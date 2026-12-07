---
name: prove-it-works
description: "Prove a change on the real thing with a check, its command, and output. Use when you test a change, judge a worker's result, or say done."
license: MIT
metadata:
  kind: rule
  owns: "what counts as proof that a change works"
  serves: "build, review, close"
  needs: "a behavior or a claim"
  gives: "a failing then passing check with its output, and each claim's ladder step"
  conflicts: ""
  users: "implement, review, checked-units"
  source: "blocks/prove-it-works/SKILL.md (rule moved from its former skill on 2026-10-13); blocks/red-first-check (merged here 2026-10-13)"
---

## Rules
- This block answers how a claim was proven. For source agreement, see `blocks/cite-sources/SKILL.md`; for the claim-to-proof map, see `blocks/done-when-evidence/SKILL.md`.
- Check the real thing. A build, a green lint, a file timestamp, a cached screenshot, a tool's success message, or a worker's summary is a proxy, and a proxy does not prove the change. A receipt is not the new state, so for a file result, open the saved file and read its values.
- Choose the expected result from the requested behavior, the repository's contracts, and the standards that apply, before you use the code as evidence. Choose failure cases by the test rule below.
- Whether to add a test at all, and what makes a test bad, is owned by `skills/tdd/SKILL.md` (ADR 0178). Write no test that it calls bad, even when the rule below allows one.
- The test rule (ADR 0134). It applies to every test an agent writes or a review asks for:
  1. For each behavior, write one test of its main path through its public entry point: a CLI command, an HTTP route, or the function that callers use.
  2. Add a failure test only for a bug that a user hit, or for a guard on auth, data loss, a trust boundary, or the owner gate. A review finding about an input that no real caller sends gets a note, not a test.
  3. Check the outcome: exit code, verdict, file state, or what the user sees. Use the public outcome so changes to wording or internals can leave the test intact.
  4. For a new case of a tested behavior, add a value to the existing test. Pick one layer for a fix, so two tests do not check the same result.
  5. Keep real waits at or below 1 second, and set test deadlines explicitly. Check the deadline outcome rather than elapsed time.
  6. Never edit or delete a test to make a change pass, because that hides the conflict with the expected behavior. Stop and report the conflict.
- Shape a test so it reaches the code through its public interface. Mock only system boundaries, such as the network, the clock, or a paid API. Choose the expected value independently, so a bug in the code cannot also define the expected answer.
- Control clocks, randomness, and outside responses where they would make a test unstable. Use the real local boundary when a mock would hide the behavior you claim.
- Run the smallest relevant check after each behavior change, while the cause is still clear. You run the checks and fix the failures inside the task's scope. Use a reproducible check for done that you can run without a manual trial by the user.
- Choose the check by layer. Logic or a bug: a red/green test of the main path, or of the bug, that fails before the change and passes after it. UI: a screenshot loop plus runnable checks, such as an overflow test, a contrast check, or a lag limit. Unclear idea: a throwaway prototype.
- For a refactor, port, or version move that must keep behavior, make a canary after the finished code passes. Copy the finished code to scratch, break one changed executable line, and run the same tests against that copy. Keep the clean run's result, the canary run's own result, and the one-line patch in the task record. Run `python3 <kit>/blocks/prove-it-works/scripts/proof.py canary <clean.xml> <canary.xml> --code <source-and-test-paths> --canary-code <scratch-source-and-test-paths>`. Choose a line that exercises the changed behavior; the command checks the new failures. A canary shows that some test can fail. It does not prove coverage or that the rest of the behavior is correct.
- For a claim that tests ran, use `python3 <kit>/blocks/prove-it-works/scripts/proof.py tests <runner-result> --code <source-and-test-paths>`. Keep the runner's exit status, its full result file or log, and the command's output in the task record. Name the source and tests that the claim covers; keep result files and generated caches outside those paths. Compile-only and lint-only checks remain build proof; they do not claim that tests ran. The script owns the parsed-count and freshness guards.
- Before a golden or expected-output comparison counts as proof, run `python3 <kit>/blocks/prove-it-works/scripts/proof.py compare <expected> <actual> -- <comparator> {expected} {actual}` with the real comparison options. The script owns the one-byte self-check and keeps the golden intact. Its `compare --help` describes the byte selector and comparator exit contract. Record masks and tolerances as limits; detecting one changed byte does not prove that they preserve every real difference.
- For UI, the runnable checks decide done. Report taste as "awaiting the user's review" so test results do not stand in for taste.
- A change to model routes, rule loading, or standards selection runs the existing loader checks and keeps a case from the failure it fixes. A selection test proves selection only. Its cases include near-miss prompts expected to leave the rule unselected, each case runs more than once, and the cases stay apart from the text being tuned. A claim about how a model behaves also needs an agent run against the expected behavior, under the active host contract. When an edit changes how a skill, rule, or model route behaves, run the kept case on the old text and on the new text, with the same model and host, and record the model, the rule version, both results, and the limits in the task record.
- For a filter, a selector, or an agent instruction, keep a small fixed case set before the change: one case that must match and one near miss expected to be excluded. Add an edge case only for a bug a user hit. For review rules, the cases are a known defect that the review must find and a false alarm that it must reject. Run the set on the old and the new version.
- Rank each claim on the ladder, and say where it stopped: 1 you said so, which is worthless on its own, 2 you pointed at the real `file:line` or the library's own source, 3 you showed step by step that the bad case cannot happen, 4 you ran a script or test that calls the real code and fails loud if you are wrong, 5 you used it on the real surface (the running app, CLI, or pane). Mark claims below step 4 as unproven.
- For a worker's result, verify the diff, the file, or the running behavior, so the proof is independent of the summary.
- When a check fails, suspect the observation first, then the system.
- Prefer a check that reruns as a script over a one-time look. Keep its output in the task record as the evidence line.

## Example
Initial state: a parser change must reject an empty phone number. Expected: `parse_phone("")` raises `EmptyPhone`.
Action: add the case to `tests/test_parse.py` and run `pytest tests/test_parse.py -q`: it fails, `1 failed`. Make the change. Run it again: `1 passed`.
Result: the evidence line reads `pytest tests/test_parse.py -q -> 1 failed` then `-> 1 passed`, ladder step 4. "The code returns early on an empty string" alone would be step 3 and stays marked unproven.

## Check (script)
- Run `python3 <kit>/blocks/prove-it-works/scripts/proof.py --help` for the test-result, canary, and comparison checks. Run `python3 <kit>/blocks/prove-it-works/scripts/test_proof.py` to check the helper's main paths and evidence guards.

## Check (judge)
- Does each changed behavior show its failing then passing check, or follow this block's canary procedure for a change that must keep behavior? Quote the evidence and the command result.
- Does each test-run claim cite the kept runner result and the proof command's output? Quote both. For a canary, also inspect the scratch patch and confirm that the tests ran against the broken copy.
- Does each golden or expected-output comparison cite the real comparator's self-check output and its masks or tolerances? Quote them, or write "no output comparison".
- Does each UI behavior have a screenshot and at least one runnable check, such as an overflow, contrast, or timing check? Quote both.
- Does any claim cite only a build, a lint, or a self-report as proof? Quote it, or write "none".
- Does each claim name its ladder step, and is anything below step 4 marked unproven? Quote the claims.
- Do taste items read "awaiting the user's review"? Quote them.
- Does any new or changed test break the test rule (a wording pin, an edge case with no user bug or guard, a real wait, a second layer for one fix)? Quote it, or write "none".
