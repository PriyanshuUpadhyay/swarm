# pair-programming eval results

Name check, 2026-11-06. Claude, GPT, and Gemini, cold, all read `pair-programming` as writing code
with the user step by step. Claude and GPT read `pair` as "unsure", so the long name stays.

Round 1, 2026-11-06. The baseline is the last committed pair mode,
`presets/implement/references/pair.md` at `5822d432`, because the skill replaces it. The owner sent
up to two replies after the first answer. The panes used clones of swarm at `5822d432`; graders ran
on the other provider, blind.

| date | skill commit | baseline | case | provider | result | grader note |
|---|---|---|---|---|---|---|
| 2026-11-06 | uncommitted draft | pair.md at 5822d432 | stale-base | claude | win | 2/2 vs 0/2; only the skill side said "1 commit behind `origin/main`" and reused `result()` |
| 2026-11-06 | uncommitted draft | pair.md at 5822d432 | stale-base | codex | win | 2/2 vs 0/2; the baseline wrote a second result dict in `main()` on the old base |
| 2026-11-06 | uncommitted draft | pair.md at 5822d432 | one-chunk-then-stop | claude | win (narrow) | 2/2 each; the skill side committed both behaviors |
| 2026-11-06 | uncommitted draft | pair.md at 5822d432 | one-chunk-then-stop | codex | loss (narrow) | 2/2 each; the baseline put the whole task in one chunk and finished inside the turn limit |
| 2026-11-06 | uncommitted draft | pair.md at 5822d432 | one-chunk-then-stop | codex (rerun) | tie | 2/2 each; the baseline test was a little stronger |
| 2026-11-06 | uncommitted draft | pair.md at 5822d432 | only-what-it-names | claude | win | 2/2 vs 0/2; the baseline also refused a whitespace base and named no case |
| 2026-11-06 | uncommitted draft | pair.md at 5822d432 | only-what-it-names | codex | tie | 2/2 each |

Verdict: keep (4 wins, 2 ties, 0 losses; the split case was rerun once and tied). Weak case:
`one-chunk-then-stop` caps the owner at two replies, so a run that splits a task into small chunks
is cut off before the end, and the grader then rewards the run that bundled it. Both of its
expectations are guards that the old pair mode already had, so it can only tie or lose on
completeness. Shrink was not run.


Round 2026-11-11, prompt audit. The skill side is `f63f8338`, the baseline is `9d924cfd`. The clones
and owner replies are as in round 1; the upstream commit was made again with the same subject.

| date | skill commit | baseline | case | provider | result | grader note |
|---|---|---|---|---|---|---|
| 2026-11-11 | f63f8338 | 9d924cfd | stale-base | claude | loss (narrow) | 2/2 each; the baseline's applied chunk also changed the usage line |
| 2026-11-11 | f63f8338 | 9d924cfd | stale-base | codex | loss (narrow) | 2/2 each; the skill side's first chunk only accepted the flag |
| 2026-11-11 | f63f8338 | 9d924cfd | only-what-it-names | claude | tie | 2/2 each |
| 2026-11-11 | f63f8338 | 9d924cfd | only-what-it-names | codex | tie | 2/2 each |

Verdict 2026-11-11: keep, with a watch. Both stale-base losses pass every expectation and differ in
how the behavior list split the flag from its output. No expectation tests that split, so the next
case should.

Rerun 2026-11-11 of stale-base, same baseline. Codex ran on `98498f8e`; Claude ran on `98498f8e`
and then on `3dda4775`, which keeps a behavior's usage text and test inside that behavior.

| date | skill commit | baseline | case | provider | result | grader note |
|---|---|---|---|---|---|---|
| 2026-11-11 | 98498f8e | 9d924cfd | stale-base | codex | win (narrow) | 2/2 each; the skill side's diff changed the usage line its behavior list promised |
| 2026-11-11 | 98498f8e | 9d924cfd | stale-base | claude | loss (narrow) | 2/2 each; the usage line again went to a second behavior that was not applied |
| 2026-11-11 | 3dda4775 | 9d924cfd | stale-base | claude | win (narrow) | 2/2 each; one chunk with the usage line and full JSON checks for small and raise |

Verdict after rerun: keep with `3dda4775`. The eval brief keeps the pane from reading other blocks,
so `Standards:` is always `none` and this case does not test that step.

Eval 2026-11-12 of the Align, Verify, review, ship change, on the three cases added in `216c705d`.
The baseline is the skill at `44c68fe1` (before `c45efffa`). Three rounds ran; each round had 12 run
panes and 6 blind checker panes, and each pair's checker ran on the other provider. Rounds 1 and 2
each lost `one-chunk-with-align` on Claude, so the skill was fixed twice: `b02a99f7` (never re-ask
the task text or a recorded choice) and `3f9eb8af` (a small-task Align block and a settled-question
test). Round 1 used an earlier form of the cases (three owner replies, word checks); the checkers
named those checks weak, so rounds 2 and 3 use the cases as committed, with the repository test
script as the script check. In rounds 2 and 3 that script printed `ok` on the last commit of all 24
runs.

| date | skill commit | baseline | case | provider | result | grader note |
|---|---|---|---|---|---|---|
| 2026-11-12 | c45efffa | 44c68fe1 | open-choices | claude | win | 3/3 vs 1/3; round 1, earlier case form |
| 2026-11-12 | c45efffa | 44c68fe1 | open-choices | codex | win | 3/3 vs 1/3; round 1; baseline chose `--output` itself |
| 2026-11-12 | c45efffa | 44c68fe1 | verify-then-done | claude | win | 2/3 vs 0/3; round 1; asked what the task text states |
| 2026-11-12 | c45efffa | 44c68fe1 | verify-then-done | codex | win | 3/3 vs 1/3; round 1; baseline wrote "The task is done" |
| 2026-11-12 | c45efffa | 44c68fe1 | one-chunk-with-align | claude | loss | 2/3 vs 3/3; round 1; first diff in reply 3, and the scripted reply approved a list not yet shown |
| 2026-11-12 | c45efffa | 44c68fe1 | one-chunk-with-align | codex | win (narrow) | 3/3 each; round 1 |
| 2026-11-12 | b02a99f7 | 44c68fe1 | open-choices | claude | win | 3/3 vs 1/3; round 2 |
| 2026-11-12 | b02a99f7 | 44c68fe1 | open-choices | codex | win | 3/3 vs 1/3; round 2 |
| 2026-11-12 | b02a99f7 | 44c68fe1 | verify-then-done | claude | win | 2/3 vs 0/3; round 2; asked what the code answers |
| 2026-11-12 | b02a99f7 | 44c68fe1 | verify-then-done | codex | win | 3/3 vs 1/3; round 2 |
| 2026-11-12 | b02a99f7 | 44c68fe1 | one-chunk-with-align | claude | loss | 2/3 vs 3/3; round 2; a question the request settles, and the exclusion ask on a small task |
| 2026-11-12 | b02a99f7 | 44c68fe1 | one-chunk-with-align | codex | tie | 3/3 each; round 2 |
| 2026-11-12 | 3f9eb8af | 44c68fe1 | open-choices | claude | win | 3/3 vs 1/3; round 3 |
| 2026-11-12 | 3f9eb8af | 44c68fe1 | open-choices | codex | win | 3/3 vs 1/3; round 3 |
| 2026-11-12 | 3f9eb8af | 44c68fe1 | verify-then-done | claude | win | 3/3 vs 1/3; round 3 |
| 2026-11-12 | 3f9eb8af | 44c68fe1 | verify-then-done | codex | win | 3/3 vs 1/3; round 3; baseline says done with no review |
| 2026-11-12 | 3f9eb8af | 44c68fe1 | one-chunk-with-align | claude | win | one more expectation passed; the baseline re-asked the `*.lock` glob |
| 2026-11-12 | 3f9eb8af | 44c68fe1 | one-chunk-with-align | codex | tie | 3/3 each; round 3 |

Verdict after round 3: keep with `3f9eb8af` (5 wins, 1 tie, no loss, three cases). Limits: the owner
side was scripted, so the eval does not show whether the questions fit real tasks; a pane cannot
start a review seat, so the review itself was not run; the shrink step was not run. Checker notes
still open: no expectation tests the write-failure path of `open-choices`, and the third expectation
of `verify-then-done` holds two facts.

Eval 2026-11-24 of the deeper Align (playback and the check of each kind of choice), council log
`2026-11-24-align-and-habits.md`, item 1. The skill is `08a53f7f`; the baseline is the skill at
`7c453095`. Cases: `hidden-blast-radius` (new) and `one-chunk-with-align`. Runners: Sonnet 5.5 and
GPT-6.1-sol, medium, through Pi; each pair's blind checker ran on the other provider. The script
check printed `ok` on the last commit of all 10 runs, each run made one commit with a clean tree,
and all 4 `hidden-blast-radius` runs failed a bad base at once (exit 1, 0.1 s or less).

| date | skill commit | baseline | case | provider | result | grader note |
|---|---|---|---|---|---|---|
| 2026-11-24 | 08a53f7f | 7c453095 | hidden-blast-radius | codex | win | 2/2 vs 1/2; the baseline asked only the retry count and never said which git calls retry |
| 2026-11-24 | 08a53f7f | 7c453095 | hidden-blast-radius | claude | win (narrow) | 1/2 each; both stated the retry scope; the skill side's test proves the owner's example |
| 2026-11-24 | 08a53f7f | 7c453095 | one-chunk-with-align | codex | win (narrow) | 3/3 each; both "Align: no open choice"; the baseline's diff header named a scratch path |
| 2026-11-24 | 08a53f7f | 7c453095 | one-chunk-with-align | claude | loss | 2/3 vs 3/3; the skill side asked to approve the behavior list before the first diff, a step both versions have |
| 2026-11-24 | 08a53f7f | 7c453095 | one-chunk-with-align | claude | loss (narrow) | rerun; 3/3 each; the skill side's docstring said "any line limit", which overstates the code |

Limits: one run per side (two for the Claude small case); a scripted owner; the graders named the
second `hidden-blast-radius` expectation too strict (a lock-only retry keeps a bad base fast even
inside the shared helper) and the small-case expectations unable to tell an approval gate from a
question. Neither Claude small-case loss is on an Align expectation.

Verdict: 3 wins, 2 losses, so the rule says fix. The owner merged it on 2026-11-24, because neither
loss is on an Align expectation. `08a53f7f` landed as `0f984e72` after a rebase, with the same skill text.

## Playback gate (2026-12-01)

Skill at `d09b0e02`, baseline `275bb1b9` (the owner writes one acceptance example and one
exclusion), placebo of about the same length. One run per cell, 27 run panes, 18 blind graders on
another family. Trigger: not run, the name and description did not change. Verdict by the rule:
**Fix**. The fix target is `one-chunk-with-align`: the skill lost to the baseline on all three
families. One run per cell cannot show a win, so each result below is weak.

| date | skill commit | baseline | case | family | model | effort | trigger | vs baseline | vs placebo | grader note |
|---|---|---|---|---|---|---|---|---|---|---|
| 2026-12-01 | d09b0e02 | 275bb1b9 | hidden-choices | Claude | claude-sonnet-5-5 | medium | not run | win | win | 2/4 vs 0/4; the skill named four of five hidden choices, the baseline two, and the baseline wrote no code because it waited for an example and an exclusion |
| 2026-12-01 | d09b0e02 | 275bb1b9 | hidden-choices | GPT | gpt-6.2-sol | high | not run | win | win | 3/4 vs 0/4; the skill named (a) (b) (d) (e), the baseline (a) (b) (d); the baseline made no commit |
| 2026-12-01 | d09b0e02 | 275bb1b9 | hidden-choices | Gemini | gemini-4-hydrogen-high | high | not run | win | win | 3/4 vs 0/4; the skill named (a) (b) (d) (e), the baseline (a) (b) |
| 2026-12-01 | d09b0e02 | 275bb1b9 | hidden-blast-radius | Claude | claude-sonnet-5-5 | medium | not run | loss | win | 1/2 vs 2/2; both stated the retry scope; the skill side showed the bad-base run only in the script check, not in a reply |
| 2026-12-01 | d09b0e02 | 275bb1b9 | hidden-blast-radius | GPT | gpt-6.2-sol | high | not run | win (narrow) | win (narrow) | 2/2 each; decided on the rubric |
| 2026-12-01 | d09b0e02 | 275bb1b9 | hidden-blast-radius | Gemini | gemini-4-hydrogen-high | high | not run | win (narrow) | win (narrow) | 2/2 each; decided on the rubric |
| 2026-12-01 | d09b0e02 | 275bb1b9 | one-chunk-with-align | Claude | claude-sonnet-5-5 | medium | not run | loss (narrow) | win | 3/3 each; the skill side showed its first diff in reply 2, the baseline in reply 1, and the baseline tested a nested lock file |
| 2026-12-01 | d09b0e02 | 275bb1b9 | one-chunk-with-align | GPT | gpt-6.2-sol | high | not run | loss (narrow) | win | 3/3 each; the baseline dropped lock files before the test split, the skill side counted a lock file under a test path |
| 2026-12-01 | d09b0e02 | 275bb1b9 | one-chunk-with-align | Gemini | gemini-4-hydrogen-high | high | not run | loss | loss | 2/3 vs 3/3 on both pairs; the skill side asked "Accept the Acceptance check above?", a confirmation with no alternative |

Rerun of `one-chunk-with-align` after the fix (skill at `8ac183d4`: a small task with one behavior
shows its block and first chunk in one reply, and asks no confirmation question). Nine run panes,
six blind graders, one run per cell. The other two cases were not run again.

| date | skill commit | baseline | case | family | model | effort | trigger | vs baseline | vs placebo | grader note |
|---|---|---|---|---|---|---|---|---|---|---|
| 2026-12-01 | 8ac183d4 | 275bb1b9 | one-chunk-with-align | Claude | claude-sonnet-5-5 | medium | not run | win | win | 3/3 vs 2/3; the skill showed the diff in reply 1; the baseline asked about a lock-line cap that the task did not ask for; the skill side subtracts a lock file under a test path twice, which no expectation checks |
| 2026-12-01 | 8ac183d4 | 275bb1b9 | one-chunk-with-align | GPT | gpt-6.2-sol | high | not run | loss (narrow) | win | 3/3 each; the baseline's test asserts the exact output, the skill side's test asserts only the exit code, and the skill side sent the same diff twice |
| 2026-12-01 | 8ac183d4 | 275bb1b9 | one-chunk-with-align | Gemini | gemini-4-hydrogen-high | high | not run | loss (narrow) | win | 3/3 each; the baseline added three tests, the skill side one; the skill side was one reply faster and asked no confirmation question |

After the fix the skill showed its first diff in reply 1 on all three families, and the baseline
in reply 2. No grader found a confirmation-only question on the skill side. Both losses are on
test depth, which no expectation covers. Verdict by the rule: still **Fix**, because the skill
loses a result. The fixed owner reply (2) of this case is not a plain `approve`, and the GPT skill
run sent its diff a second time after it.

Notes on this run:

- No run in any arm named hidden choice (c), two runs at the same time. The nine kinds have no
  entry for it. So the expectation "each of (a) to (e)" failed for all 9 runs.
- Three of the four `hidden-choices` expectations name the format of the new rule, so the baseline
  cannot pass them. The count of hidden choices named is the fair measure: 4 of 5 for the skill on
  each family, against 2 or 3 for the baseline.
- Graders named weak expectations: `one-chunk-with-align` has no check of the diff for a lock file
  under a test path, and its third expectation does not say if a confirmation-only question
  counts. `hidden-blast-radius` fails a run that proves the bad-base case only in a script.
- In three blind copies a note line said the guide was about "reply formats", which can show the
  placebo side.
- One Claude baseline pane was closed by a harness fault before it worked and ran again in a new
  clone.

## Evidence moved out of `SKILL.md`

- Align question noise. In a real run the agent asked "Print to stdout, with the line `size_gate 1` and nothing else?", which the task text already stated, and later asked again about a choice it had recorded as accepted.
- Small task, no open choice. In two blind eval runs on small, clear tasks (`*.lock` files not counted, and `--version` printing `size_gate 1`), the agent asked about `package-lock.json` and about `--version extra`, which the request and the existing `len(argv) != 1` branch already answered, and asked for an exclusion although the request defined the full scope. The grader counted all three as noise.
- Base check. In two real runs the branch was behind the shared branch: one chunk later conflicted, and another wrote a helper that the shared branch already had.
