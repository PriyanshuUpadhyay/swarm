---
name: council
description: 'Debate one pinned question with three voices for one recommendation. Use when asked for a council, or when good is unclear: bugs, security, trade-offs.'
---

# Council

Three independent voices in separate sessions debate one pinned question and produce one advisory recommendation. The
top-level session is the chair: relay messages, correct grounding, judge convergence, and
synthesize. Do not vote as a fourth voice.

The council leaves the final design decision to the user and does not start implementation, because it only advises. Seats
inspect evidence and write only council scratch artifacts. Briefs and seats follow the kit block
`blocks/subagent-brief/SKILL.md`, and the chair runs seats as the kit block `blocks/run-workers/SKILL.md`
says. The kit root, with its `blocks/` and `references/` folders, is two folders up from this skill's folder. End with the options, evidence, disagreement, and the decision
that remains with the user.

## When a council fits

A council only refines what it receives. Three voices cannot supply the goal or the context that the task lacks.

- Pick a council when you cannot say up front what good looks like. Examples are a bug hunt, a security review, a list of edge cases, and a design trade-off that is still open.
- When you can state the intent and have the context, do not pick a council. Write the intent and context first, then plan, implement, and verify with one model.
- When the task needs both, settle the intent and context first. Then convene the council on the one open question.

The first sentence of the reply says which case applies.

## Start or continue

Start directly with no plan ceremony: create `$COUNCIL_DIR` below, write the pinned brief, launch the three seats, run Rounds 0–3, write the durable decision log, close the seats, and remove `$COUNCIL_DIR`.

On `council continue <folder>`, read `<folder>/transcript.md` and the latest round files from an active `$COUNCIL_DIR` (before close removes it), reuse resolved constraints, and continue from the next unfinished round. This skill is tested by `skills/skill-eval/SKILL.md`, with its cases and results in `evals/`.

## Execution backend

`blocks/run-workers/SKILL.md` selects the host and its reference; the council names no host.
`blocks/run-workers/SKILL.md` owns launch, retry, degraded runs, and close. The council adds:

- Every voice is a persistent, visible, interactive pane rooted at the invoking surface. A native
  subagent does not replace a voice.
- The roles are `council.claude`, `council.gpt`, and `council.gemini`. `references/roles.md` gives
  each seat the shared rule, and `council.claude` and `council.gpt` also get a method card. The card stays with the seat, so a seat on a fallback
  runner keeps its card.
- These role IDs are routing aliases, not provider identities. The voices need not use distinct
  providers or model families. Record each seat's actual provider and model, with its method,
  in the brief, transcript, and output trail. Name each runner by its real provider.
- Every seat is report-only, as `blocks/subagent-brief/SKILL.md` says; its result file is its council
  scratch result.
- Reuse the same three seats for every round, and start the next round only when no seat is
  working.

## Run state

Use the temporary council-input path in `references/run-folder.md`:

```sh
COUNCIL_RUN_ID="${CODEX_THREAD_ID:-${CLAUDE_CODE_SESSION_ID:-council-$(date +%s)}}"
COUNCIL_DIR="${TMPDIR:-/tmp}/councils/${COUNCIL_RUN_ID}"
COUNCIL_WORKSPACE="$(pwd -P)"
mkdir -p -m 700 "$COUNCIL_DIR"
access=~/.claude/scripts/ensure-council-access.py  # owner's machine only; not in the kit yet
if [ -x "$access" ]; then "$access" --council-dir "$COUNCIL_DIR" --workspace "$COUNCIL_WORKSPACE"; fi
```

Without that script, each seat's CLI must be able to read and write `$COUNCIL_DIR`; the first seat
that cannot write there names it in its reply.

Persist the selected backend, every captured pane/surface/thread identifier, voice outputs, and one
append-only `transcript.md`. Run `python3 -I scripts/council.py --help` (in this skill's folder,
passing `--run-id "$COUNCIL_RUN_ID"` to `start` so it shares `$COUNCIL_DIR`) for deterministic
`0700` scratch setup, prior-log search, 3-round cap and timing, Round-1 schema linting, Round-2/3
`CONCEDED`/`REFUTED` citation checks, and external log gating before cleanup.
Relay prompt-file paths and concise answers; do not copy raw tool
streams into the chair context.

## Pinned brief

Every voice receives the same brief, pinned for a judgment as `blocks/subagent-brief/SKILL.md` says.
Each brief adds the shared rule and that seat's card from `references/roles.md`, word for word.
The seats differ by method, so their positions do not repeat one another.

## Protocol

### Round 0 — clarify

Send Round 0 and Round 1 in one ask to all three voices. A voice with direction-changing
questions writes only its questions and stops. Each question says which answer would change
the analysis. A voice with none writes `NO QUESTIONS` and its Round-1 position in one artifact.
Filter out anything already answered, research-answerable from the pinned sources, cosmetic,
safely assumable, or based on invented scope. Put surviving questions to the user and record
the answers verbatim as resolved constraints. When a user answer changes a constraint, every
voice does Round 1 again. Otherwise, voices that stopped write their Round-1 positions.

### Round 1 — independent positions

Include the same pinned brief and the following output shape in the combined ask, before voices
see one another.

```text
ROLE: first-principles | evidence-check | none
VERDICT: GO | GO-WITH-CHANGES | NO-GO
TOP REASONS: at most 3, ranked, each from the seat's role and with its proof
BIGGEST RISK
WHAT WOULD CHANGE YOUR MIND
```

Round 1 is one parallel round. Apply `blocks/run-workers/SKILL.md` for result acceptance,
then check the returned artifact against this council's protocol. Do not wait for a slow seat past the round
deadline plus the backend's one bounded resume. When two artifacts are accepted and the third seat
is still degraded, continue with two positions and say so in the output; re-prompt a seat only through the backend's resume.

**Convergence check.** When all three verdicts share a bucket, the recommended setups or options
agree, and no voice names an objection the others left unanswered, stop here and write the output
as unanimous with the round-1 reasons. A shared verdict label with different recommended setups
is not convergence; run cross-examination. Cross-examination is for a split, a setup difference,
or an open objection, not a ritual.

### Rounds 2–3 — cross-examination

Run only when the convergence check fails. Round 2 and 3 asks send only the brief path, the other
seats' latest position files, and the list of points still split. The path lets a resumed seat
re-read its coordinates. Do not resend the brief text. A seat keeps its role in every round, and
changes its position only for new evidence, which it names. Agreement alone is not a reason. After each round, the
chair writes settled points as `Resolved:` lines in `transcript.md`. Each line cites the position
file of each seat that agrees, or the user's decision. A point that any seat still contests stays
in the split list. Each next ask names the resolved points as
settled, not to be re-argued. Ask each voice to address the other positions by name, concede where
they are right, refute with evidence where wrong, and restate its current verdict plus strongest
reason. Every CONCEDED and REFUTED bullet must cite a file:line inside the pinned coordinates or a
URL; the chair rejects an artifact whose concession or refutation has no citation and re-prompts
the seat once for the citation. Preserve each provider's own thread/conversation continuity.

Stop as soon as all three share a verdict bucket and no unresolved objection remains. After round 3,
present the split and ask the user to break the tie. Send no fourth round. Do not manufacture consensus.

## Output

```text
## Council verdict: GO | GO-WITH-CHANGES | NO-GO (unanimous | 2–1 | human-decided)

Consensus reasoning: 2–4 sentences.
Required changes: all accepted changes, when applicable.
Dissent / residual risk: anything still contested.
Per-seat trail: one line per seat with role ID, method (first-principles | evidence-check | none), actual provider, and actual model.
```

Weigh the positions by their proof, not by the count of seats. A claim that the evidence-check
seat marked not proven carries no weight in the consensus reasoning.

Follow the loaded session reply rules. Include the verdict, consensus reasoning, all required
changes, dissent or residual risk, and per-seat trail in the reply. The Output block names the
required content; it does not add a separate summary or table before it.

## Decision log

Before Round 0, search `~/dotfiles/docs/council/` for a prior
log for the topic and reuse still-valid resolved constraints.
The caller may pin one exact decision-log path outside the inspected product repository. Use that
path when it is present, include it in every seat's pinned brief, and do not also create a repository
log. An internally triggered planning Council must receive such an external path. Otherwise, use
the council log path in `references/run-folder.md`. Write the log outside the inspected repository, because a public repository would
publish its private paths. Include the artifact pointer,
Round-0 Q&A, models actually used, final verdict, required changes, dissent, per-seat trail, the round
at which the council converged, and each round's wall time.

Close out the seats by `blocks/run-workers/SKILL.md`, remove the scratch directory only after
the durable log exists, and surface every provider failure or fallback.
