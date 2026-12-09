---
status: accepted
date: 2026-12-09
deciders: [user]
supersedes: ["0111", "0113", "0132", "0133", "0137"]
amends: ["0136", "0175"]
related: ["0172", "0178", "0185"]
informed-by:
  - 'owner, 2026-12-09: approved moving `skills/kit/` to 10 self-contained 1-hop skills plus 9 shared blocks, dropping `skills/swarm/`, `presets/`, `blocks.toml`, `step_run.py`, `implement_run.py`, `plan_chart.py`, `start_plan.py`, `preset.py`, `swarm kit`, `/api/kit`, `/api/kit/check`, and the Web UI Skills page'
  - 'council `2026-12-09-kit-folder-overhaul`: unanimous GO-WITH-CHANGES recommending code-enforced landing guards (ADR 0185), standalone `review_io.py`, contract tests, and behavioral preflight before deleting the compiler'
---

# 0186. Retire the kit compiler, presets, and Web Skills page for 1-hop skills

## Context and Problem Statement

The kit grew to 57 blocks, 2 presets (`build`, `explain`), and a Python dynamic-plan compiler
(`preset.py`, `step_run.py`, `implement_run.py`, `plan_chart.py`, `start_plan.py`, `blocks.toml`).
Chat-log evidence across repositories showed that the compiler added multi-hop indirection and step
ceremony while the real enforcement lived in action-time Rust guards (`src/guard/`, `src/task/`),
`review_check.py`, `proof.py`, `reach.py`, and `pi_voice_gate.ts`. The Web UI Skills dialog and
`swarm kit` existed only to inspect and compose `preset.py` tables (ADR 0111, ADR 0113).

## Decision Outcome

`skills/kit/` now ships ten self-contained 1-hop skills and nine shared cross-skill blocks, with no
dynamic plan compiler, no presets, and no Web Skills UI:

- **Ten shipped skills (`skills/kit/skills/`):** `code-review`, `council`, `implement`,
  `pair-programming`, `research`, `root-cause-analysis`, `skill-eval`, `tdd`, plus background
  skills `swarm-orchestrator` and `swarm-voice` (`user-invocable: false`). Each skill starts
  directly from its `SKILL.md` and loads local `references/` and `scripts/` in one hop.
- **Nine shared blocks (`skills/kit/blocks/`):** `engineering-standards`, `prove-it-works`,
  `run-workers`, `subagent-brief`, `task-file`, `todo-list`, `voice-pr`, `voice-reply`, and
  `voice-review`. Compiler metadata (`metadata:` blocks, `## Check (script)` / `## Check (judge)`)
  and `blocks.toml` are removed.
- **Kept real verification and fetch tools:** `review_check.py` (with standalone `review_io.py`),
  `review_walk.py`, `validate_citations.py`, `proof.py`, `reach.py` + `browser_read.py` (moved to
  `skills/research/scripts/`), `public-safety.sh`, and the Rust `APPROVE`-on-`HEAD` landing gate
  (ADR 0185).
- **Removed compiler and UI surface:** `skills/swarm/`, `skills/simplest-design/` (folded into
  `implement/references/simplest-design.md`), `skills/socratic-tutor/`, `presets/`, `contracts/`,
  `references/step_*.py`, `references/block_*.py`, `implement/scripts/` (including `size_gate.py`,
  superseding ADR 0133), `start_plan.py` (amending ADR 0175 so Align playback stays in
  `pair-programming` prose rather than a plan-compiler script), 48 single-skill or unused blocks,
  `swarm kit`, `GET /api/kit`, `POST /api/kit/check`, the Web UI Skills dialog
  (`web/src/core/skills*.ts`, `web/src/core/skill-*.ts`, `web/src/react/skills*.tsx`,
  `web/src/react/skill-graph.tsx`), and its sole-consumer vendored layout
  `web/src/vendor/pele-layered.ts` (and `web/NOTICE` Pele entry).
- **Contract checks and behavioral preflight:** `test_plugin_skills.py` asserts the exact 10 skills
  and 9 blocks plus ADR 0172 description limits; `test_block_refs.py` verifies `blocks/<id>` and
  `skills/<skill>/references/<path>.md` paths without `blocks.toml`; `test_kit_contract.py` guards
  Rust/TS hardcoded kit paths, `pi_voice_gate.ts`, and `review_*.py` independence. Before Phase 3
  deletions, four behavioral preflight checks ran (cold cross-CLI `pi` seat on `research continue`,
  `review_check.py` `APPROVE`/`STALE`, live `swarm task land` refusal on unreviewed `HEAD`, and
  `test_reach.py` browser fallback). This amends ADR 0136 by generalizing its standalone-skill model
  to all ten shipped skills while removing its `swarm` front door/presets clause and deferring full
  `skill-eval` reruns across the rewritten skills past this overhaul.
- **Migration and enforcement boundaries:** `Mode: auto` quoted-owner-words gating moves from
  deleted `implement_context.py` to prompt instructions in `implement/SKILL.md`, while landing
  protection stays code-enforced in `swarm task land` (ADR 0185) and pair diff-card gating
  (blocking chained `cat <file>.diff` while `tmp/pair/*.md` says `Status: active`) stays in
  `src/guard/walls.rs`; pair edit approval remains a prompt rule (and any out-of-repo hook). Any
  pre-existing open `tmp/flow/<date>-<branch>/` step-run folder can be finished manually or resumed
  in a new `tmp/work/` or `tmp/pair/` task file. After installing this release, run
  `swarm setup plugin` and verify copied plugin installs (such as AGY and Codex) do not keep
  retired `swarm`, `simplest-design`, or `socratic-tutor` skill folders; uninstall and reinstall a
  CLI's plugin copy if its installer merges rather than replaces files.

## Consequences

- Good: Agents invoke skills directly in one hop with no plan compilation, lock files, or chart
  generation overhead across Claude Code, Codex, Antigravity, and pi.
- Good: Real guarantees remain enforced in code (`swarm task land`, `src/guard/walls.rs`,
  `pi_voice_gate.ts`, `review_check.py`, `proof.py`, `reach.py`) rather than prompt choreography.
- Trade-off: The Web UI no longer includes a Skills graph/composer dialog; skill discovery lives in
  each CLI's slash menu and the `skills/kit/` folder.
