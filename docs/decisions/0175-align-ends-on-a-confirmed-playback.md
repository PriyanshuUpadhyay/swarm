---
status: accepted
date: 2026-11-30
deciders: [user]
informed-by:
  - 'owner, 2026-11-30: chose option "b" (playback as the gate, plus a visible checklist)'
  - 'owner, 2026-11-30: "wtf is one accpetence and one exculsion. that does not help with alignment at all"'
  - 'owner, 2026-11-30: "Each assumption line becomes a numbered question with its default, so a yes answers it by number"'
  - 'owner, 2026-11-30: "Every plan needs an `## Align` section; a small task writes its one short block there"'
  - 'report ~/.swarm/reports/2026-11-30-align-step-gap.md'
  - 'council ~/dotfiles/docs/council/2026-11-11-daily-workflow.md, lines 16 and 29: "Both are unproven."'
  - 'APIV source (kem_glitch reel DgAgLrRAbga, 2026-11-21): alignment ends when "the model can tell you your goal and what you expect in its own words"'
---

# 0175. Align ends on a confirmed playback

## Context and Problem Statement

The Align step asked the owner to write one acceptance example and one exclusion. This came from
the council log `~/dotfiles/docs/council/2026-11-11-daily-workflow.md` (lines 16 and 29), which
says "Both are unproven." Since 2026-11-24 the owner skipped them in 6 of 8 asks (report
`~/.swarm/reports/2026-11-30-align-step-gap.md`). The owner also said they do not help with
alignment. The APIV source ends alignment when the model can state the goal and the expected result
in its own words. The agent, not the owner, must show that it understands.

## Decision Outcome

Align ends on the owner's confirmation of a playback block that the agent writes: `Goal`, `Built`,
`Not built`, and `Acceptance`. Each block line that the agent infers is marked `assumption` and is asked as a
numbered question with its default (owner, 2026-11-30). On a
code task with an open choice, the nine kinds of choice show as settled (with a source) or as a
question. `start_plan.py` refuses an `## Align` table with no `Playback` row, and refuses it when `plan.md`
has no `## Playback` section, or when that section has no `Goal:` line with real text, or no `Acceptance:` line
(`Answers:` for a research, review, or explain plan). Every plan has an `## Align` section, and a small task writes its
short block there (`Align:`, `Acceptance:`, `Not built:`); `start_plan.py` refuses a plan with no
`## Align` section. A small task, and a
research, review, or explain run, show no list of kinds. No rule asks the owner to write an example
or an exclusion.

## Consequences

An agent-written block can lead to a passive `yes`. The `assumption` mark and the eval case
`hidden-choices` are the guards. No measurement yet shows a better result.
A plan that was approved before this change, with no `## Align` section or no `Playback` row, is
refused by `start_plan.py` until the plan gets them and a new approval.
The small form needs no owner confirmation. In a plan, the plan page guards it. In a standalone
pair, the chunk `approve` guards it (owner accepted, 2026-12-01).
The 2026-12-01 eval showed that the new rule won `hidden-choices` on three families. It lost
`one-chunk-with-align` to the baseline on three families (`skills/kit/skills/pair-programming/evals/results.md`).
Two changes came from it. A small task with one behavior shows the block, the behavior, and its
first chunk in one reply, and the `approve` of the chunk accepts all three. The state-ownership kind
now asks who writes the data or state, and what two runs at the same time do to it. The rerun of the
small case after the fix won on one family and lost narrowly on two, on test depth. `hidden-choices`
did not run again after the fix.

## Confirmation

`python3 -I skills/kit/blocks/plan-review/scripts/test_start_plan.py` prints `ok`, and
`rg -n -i -U 'exclusion|acceptance\s+example' skills/kit/skills/pair-programming/SKILL.md` prints
nothing.
