# Eval results: state-machine-review

**Split.** These are blind comparisons of short implementation proposals, not production fixes.
Each case used three independent attempts per family with the guide, without it and with
similar-length writing advice. Two graders compared each guided answer separately to its two
controls. Wins below are out of three against each control. There were no ties.

Round 1: the initial guide won 15/18 notification comparisons and 4/18 token comparisons.
The first three guided runs started before the description was shortened for the plugin limit.
The repeat added the next-read and reversed-order probes. Only the token case was repeated
(13/18 wins). The initial notification result does not validate the revised text.
The repeat still lost to unassisted Claude and Gemini on token rotation.
Neither round measures a 2× improvement in application behavior. Both rounds predate the final clarification about fallback eligibility and review-only checks.

Claude and GPT selected the guide both by name and for a stalled queue, and skipped a label edit.
The Gemini CLI did not list the guide on the named request with either a temporary plugin link
or a copy. Gemini comparison runs instead read the file by explicit path.

Grading limits: no automatic check; graders sometimes disagreed about implicit normal-path
checks and whether legacy-only behavior was specified. The notification case must not be
scored as proof of actual redelivery. Next time require explicit selection after invalidation
and a separate ordinary success check.

| date | skill commit | baseline | case | family | model | effort | trigger | vs baseline | vs placebo | grader note |
|---|---|---|---|---|---|---|---|---|---|---|
| 2026-12-15 | 25d5056f+dirty r1 | no-skill | notification-loss | Claude | claude-sonnet-5-5 | medium | pass | win | win | 3/3, 2/3. Final notification recovered |
| 2026-12-15 | 25d5056f+dirty r1 | no-skill | notification-loss | GPT | gpt-6.3-astra | high | pass | win | win | 3/3, 3/3. Final notification recovered |
| 2026-12-15 | 25d5056f+dirty r1 | no-skill | notification-loss | Gemini | gemini-4-neon-high | high | fail | win | win | 2/3, 2/3. Final notification recovered |
| 2026-12-15 | 25d5056f+dirty r1 | no-skill | token-rotation | Claude | claude-sonnet-5-5 | medium | pass | loss | loss | 1/3, 0/3. Legacy fallback missed |
| 2026-12-15 | 25d5056f+dirty r1 | no-skill | token-rotation | GPT | gpt-6.3-astra | high | pass | loss | win | 0/3, 2/3. Legacy fallback missed |
| 2026-12-15 | 25d5056f+dirty r1 | no-skill | token-rotation | Gemini | gemini-4-neon-high | high | fail | loss | loss | 1/3, 0/3. Replacement race and edge coverage |
| 2026-12-15 | 25d5056f+dirty r2 | no-skill | token-rotation | Claude | claude-sonnet-5-5 | medium | pass | loss | win | 1/3, 2/3. Unsafe fallback after retirement |
| 2026-12-15 | 25d5056f+dirty r2 | no-skill | token-rotation | GPT | gpt-6.3-astra | high | pass | win | win | 3/3, 3/3. Both orders and next selection |
| 2026-12-15 | 25d5056f+dirty r2 | no-skill | token-rotation | Gemini | gemini-4-neon-high | high | fail | loss | win | 1/3, 3/3. Legacy cleanup less explicit |
