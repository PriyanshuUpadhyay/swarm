---
name: planner
description: "Write a plan with a done-when and a step table that names the blocks, needs, and reason for each step. Use when any task starts."
license: MIT
metadata:
  kind: step
  owns: "which blocks a task uses, in which order, with which inputs"
  serves: "swarm"
  needs: "a task"
  gives: "plan.md, a step table with writes and blocks, and a Chosen blocks table"
  conflicts: ""
  users: "swarm"
  source: "docs/blocks.md (The model: plan block, ledger, end condition); references/step-run.md (step table, Needs); blocks/requirements/SKILL.md (done-when claims)"
---

## Rules
- The kit's [`references/plan-layout.md`](../../references/plan-layout.md) owns how this file's schema fits the reply layout.
- Make the run folder by the kit's [`references/run-folder.md`](../../references/run-folder.md), and write `plan.md` in it.
- Before drafting the plan for approval, apply `Align in rounds` in `skills/pair-programming/SKILL.md`. That section owns the conversation and its short `## Align` record in this plan.
- When a verb sent the task, start from that verb's preset, as `skills/swarm/SKILL.md` defines it. Copy its table into `plan.md`, add the Writes column below, and write `Preset: <verb>` on the line under the title. Add a mode, as in `Preset: code-review walk`, only for a verb whose modes have their own presets. Add blocks or steps where the task needs them, but keep the steps and Needs of the implement preset, because `skills/implement/SKILL.md` says its `start` refuses any other. When you drop a preset step, add a line `Dropped steps: <step> (<reason>), ...` under the step table, so the owner sees it.
- When the preset has an `Offers:` line, read each offered block's line. Add it to a step when the task needs it. For each offered block that no step loads, add an `Offered` row to the blocks table with why it stays off, so the owner can say "add Y".
- List the blocks with `rg -N '^(name|description|  kind|  needs|  gives|  conflicts|  parts):' <kit root>/blocks/*/SKILL.md`. A `parts:` line marks a family parent. A step that loads a part also loads its parent, so the parent gets its own `Chosen` row. A parent id in a Block cell loads all of its parts, so a Block cell names only the parts the step needs. Pick from that list only. Read a block's full file only when its line does not settle the choice.
- `plan.md` is the page the owner reads, so it shows the work and keeps the plumbing in a fold. Its sections, in this order:
  1. `# Plan: <the task in one line>`, the `Preset:` line when a verb sent the task, one or two sentences on the result, and `Next action: <what the owner does>`.
  2. `## What you will get` as a numbered list of the questions the run answers (research), or `## What changes` (other tasks): one concrete case, as `Before:` and `After:` lines with real names and values. The owner judges the plan by this section, so it names what the work changes, not how the agent works.
  3. `## Your choices`: each choice that the owner can still flip, as `### Choice N · <the question>` and one bullet per option with what it gains and what it costs. Mark the chosen or default option in bold, and put the riskiest choice first. Write `No open choice.` when Align settled all of them.
  4. `## The work, drawn`: one picture of the subject, not of the agent's steps, such as one real call, a data path, or a screen before and after. It has an `*Answers: <the question>*` line over it and at most 6 boxes. When no picture helps, write one line `No picture: <the reason>` instead, so the owner sees the reason.
  5. `## Known and to check`: the few facts that decide the plan, each a `### Block N · <the fact>`. Its first line starts with `Known (<source>).` or `To check in step N.`. It ends with a `So in this plan:` line that names what the fact changes. Leave the section out when no fact changes a step.
  6. `## Bounds`: bullets with the budget (time, workers) and each thing the plan does not do.
  7. `## Approve allows`: `plan_chart.py` writes it from the step table, with the paths each step may edit and the steps that start workers. Do not write it by hand.
  8. `## Done when`: the line `Done when: <the result in one short line>`, one bullet per claim, then a line `Evidence:` and one bullet per proof. Choose that evidence by `blocks/requirements/SKILL.md`, and map results by `blocks/done-when-evidence/SKILL.md`. Write each claim and each proof as one short line, with no `(1) ... (2) ...` list inside a line.
  9. `<details>`, `<summary>How it runs (for the agent)</summary>`, then `## Steps`, `## Playback` when the plan has an Align table, `## Align`, and `## Step table` with the step table and the blocks table, then `</details>`. Each part keeps its own heading, because `## Steps` and `## Align` each run to the next heading.
- `## Steps` holds one brief for each step between the first and the last, as `### N · <plain name>` and then a `Step: \`NN-word\`` line. A brief is bullets with the real work. A research brief has `Look in` (paths, sites) and `Result:`, and a `deep-search` step's brief also has `- Seed searches:` with two or more `  - ` lines. A build brief names each `file:line` it changes, each test with what the test asserts, and `Result:`. Its last bullet is `Skill blocks:` with the step's blocks. `step_run.py start` copies each brief into its step file, so the worker gets the text the owner approved. A `mermaid` or `html` diagram in a brief reaches the worker as a pointer to `plan.html`, because it can hold text the page does not show. An implement plan needs a brief for each step that is not optional, that needs a step, and that a later step needs.
- `## Align` holds the table or the small-task block that `Align in rounds` in `skills/pair-programming/SKILL.md` owns. Every plan has this section, and `start_plan.py` refuses a plan without it. A plan with an Align table also has a `## Playback` section directly before it.
- Every plan kind uses this order, implement and review plans too.
- Each diagram has a line `*Answers: <the question it answers>*` right over it and at most 10 nodes. Use Mermaid; when Mermaid draws it badly, draw it in an `html` fence by `blocks/html-diagram/SKILL.md`.
- The step table has the header `| File | Needs | Holds | Writes | Block | Why |`. A plan that copies a `Stop: chat` preset with no change may keep the preset's header with no Writes.
  - File: `NN-<word>`, numbered in the order a reader follows. The word is what other steps write in Needs. Add ` (optional)` after the name of a step that `skip` may skip; `skip` refuses any other step.
  - Needs: the words of the steps whose output this step uses, or `none`. Steps with all needs done run in parallel, so add a need only for a real input.
  - Holds: what the step gives, in a few words.
  - Writes: the repo paths the step may change, comma-separated, a folder with a trailing `/`, or `none` for a step that writes only its run folder. Two steps that can run at the same time may not write the same path or one inside the other. `done` refuses a step that changed a path outside its own Writes and those of the other active steps.
  - Block: one or more block ids, comma-separated. The step's agent reads each `blocks/<id>/SKILL.md` and follows it.
  - Why: one short line (about 12 words) that says why this step is in the plan. Put detail in the step file, not in this cell.
- Each step with Needs `none` holds the `requirements` block.
- Each step with Writes has a step with the `change-review` block that reaches it through Needs. An agent that took a writing step cannot take that review step.
- The last step is the only step whose output no step uses. It holds a `voice-` block that fits the output: `voice-reply` for a reply to the owner, `voice-teach` when the owner wants to understand a subject, `voice-review` for review comments, and `voice-pr` for PR text.
- After the step table, add the blocks table with the header `| Block | Status | Why |`. It holds one `Chosen` row for each block, each with one reason, and one `Offered` row for each offered block that no step loads. `Chosen` is exactly the set of blocks that the steps load, after the parent and part expansion that `blocks/blocks.toml` sets. Sub-blocks are the parts of a parent block, as its `metadata.parts` names them. They have their own rows, and `plan-chart` shows them under their parent.
- Two blocks that name each other in `conflicts` cannot both be in the plan. Keep one, and say why in its Why cell.
- `Amend: <N>` on its own line after the step table lets a run add N steps that write `none` with `step_run.py amend`, with no new approval. Amend refuses a step that starts workers, such as one that loads `run-workers` or `deep-search`, because the owner approved which steps do in `## Approve allows`. Leave it out (N is 0) unless the owner sets it.
- When no block fits a step, write the step with the nearest block and say what is missing in Why. Use a registered block ID so the plan can load it.
- Then run the `plan-chart` block, then the `plan-review` block. Work starts only after the owner approves.
- The owner reads the plan on the page that `plan-chart` draws, with each skill block and its description. The reply that asks for approval says in two or three lines what the plan does. The owner changes the plan with "drop X", "add Y", or "add sub-block Z". Change the steps, the step table, and the blocks table to match, run `plan-chart` again, and show the new page. Show the changed plan and get the owner's approval before work starts, so the approval covers the current plan.

## Example
Initial state: the research verb sends "can a call show the user's own number as caller ID?" in a repo that calls Twilio.
Action: write `plan.md` in the research run folder:

````
# Plan: find when a call can show the user's own number as caller ID

Preset: research

After this run you know which numbers Twilio lets us show, and what the user must do first.

Next action: approve, or annotate any card.

## What you will get

1. Which numbers can we set as caller ID? Answered in step 2.
2. Where does our code set it today? Answered in step 1.

## Your choices

### Choice 1 · Where the rule comes from

- **Twilio's own docs**: the rule as Twilio applies it today.
- Forum answers: faster to find, but they repeat rules that changed.

## The work, drawn

*Answers: where does the caller ID come from on one call?*

```mermaid
sequenceDiagram
  participant App
  participant Server
  participant Twilio
  participant Phone
  App->>Server: start the call
  Server->>Twilio: dial with callerId
  Twilio->>Phone: ring, show callerId
```

## Known and to check

### Block 1 · Caller ID is one field on the outbound leg

Known (`src/voice/dial.ts:42` sets `callerId`). Twilio reads it when it places the call to the phone.

So in this plan: step 1 traces that one field, not the whole call.

## Bounds

- Budget: one local read and one web search, no workers.
- Not doing: no code change.

## Done when

Done when: the report answers both questions with links.

- each question has an answer with a source

Evidence:
- the link check passes

<details>
<summary>How it runs (for the agent)</summary>

## Steps

### 1 · Trace the field in our code

Step: `02-local`

- Look in `src/voice/` and `server/webhooks/`.
- Result: each place that sets `callerId`, with file and line.
- Skill blocks: `local-research`

### 2 · Check Twilio's rules

Step: `03-web`

- Look in Twilio's caller ID docs and its trial limits page.
- Seed searches:
  - `Twilio verified caller ID non-Twilio number`
  - `Twilio caller ID per subaccount`
- Result: the rule with a link to Twilio's own page.
- Skill blocks: `deep-search`, `primary-sources`, `cite-sources`

### 3 · Write the report

Step: `04-report`

- Sections: the answer, the rule with its link, what the user must do.
- Skill blocks: `report`, `link-check`

## Align

Align: no open question
Acceptance: the report answers both questions with links (assumption)
Not built: nothing beyond the request

## Step table

| File | Needs | Holds | Writes | Block | Why |
|---|---|---|---|---|---|
| 01-question | none | the two questions | none | requirements | the questions frame the run |
| 02-local | question | the code path | none | local-research | step 1 |
| 03-web | question | the rule with links | none | deep-search, primary-sources, cite-sources | step 2 |
| 04-report | local, web | the report path | none | report, link-check | step 3 |
| 05-close | report | the reply | none | voice-reply | the owner reads the answer |

| Block | Status | Why |
|---|---|---|
| requirements | Chosen | the questions say when the run is done |
| (one Chosen row for each other block that a step uses) | | |
| tool-trial | Offered | no tool is picked |

</details>
````

Result: the page shows the questions, the one choice, the call picture, and one block; the three step cards with their searches sit in the fold. 02-local and 03-web run in parallel. `step_run.py start` gives `03-web.md` the brief "Check Twilio's rules" with its two searches.

## Check (script)
- `python3 -I <kit root>/blocks/plan-chart/scripts/plan_chart.py <run>/plan.md` exits 0: `Done when:` has a bullet per claim and an `Evidence:` bullet list, a research plan has a brief for each middle step, an implement plan has a brief for each middle step that is not optional, seed searches in its `deep-search` brief, a `So in this plan:` line in each building block, and an `Answers:` line over each diagram, every block exists, every Needs word names a step, the plan has no loop and one end, the end holds a `voice-` block, each step with Needs `none` holds `requirements`, each writing step is reached through Needs by a `change-review` step, no two parallel steps write the same path, the blocks table lists each block once, its Chosen rows equal to the blocks the steps use, and any other row Offered, and a plan that is not its `Stop: chat` preset, or an old approved plan that an amend charts again, has `## What changes` (`## What you will get` for research) and `## The work, drawn` with a picture of at most 6 Mermaid boxes or a `No picture:` line.

## Check (judge)
- Does each brief name real places to look and real searches, not a block name again? Quote a brief that only restates its block.
- Does an implement build brief name each `file:line` it changes and what each test asserts? Quote a brief that names a test with no assertion.
- Does any block the steps do not use hold a rule that the task needs? Quote the rule and the task text.
- Is each claim and each proof one short line, and each Why cell one short line? Quote any that run long or hold a numbered list.
- Does each Why line give a reason that the task needs, and does any step lack a block that the task needs? Quote the Why line, or the task text that no step covers.
