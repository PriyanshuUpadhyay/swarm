---
name: implement
description: 'Build, verify, review, and deliver a code change in pair or auto mode. Use when asked to implement, build, or deliver a change, or on "implement continue".'
---

# Implement

Direct-start workflow for delivering a code change with a plain Markdown task file, real checks, and an independent `review_check` `APPROVE` before landing (ADR 0185). The kit root is two folders up from this skill's folder.

## Task file and resume

Keep one durable task file following `<kit root>/blocks/task-file/SKILL.md`:

- **`auto` mode:** `<repo-root>/tmp/work/<YYYY-MM-DD>-<slug>.md`
- **`pair` mode:** `<repo-root>/tmp/pair/<YYYY-MM-DD>-<slug>.md` (the same file `pair-programming` and its `pair_diff` guard in `src/guard/walls.rs` use — never keep a second `tmp/work/` file in `pair` mode)

Record:

- `Worktree:` and `Branch:` (verify both match the current checkout before editing);
- `Mode:` (`pair` by default, or `auto, owner said: "<quoted owner words>"`);
- `Baseline:` the test command run before edits and its result;
- Goal, acceptance criteria, non-goals, simplest design notes, ordered behaviors/units with evidence and commit hashes, and review run folder.

Log asks or delegated to-dos that outlive this turn with `swarm todo add` (`<kit root>/blocks/todo-list/SKILL.md`). On `implement continue <file>`, read the task file, report done/open/current/next, and continue from the next unchecked item.

## Steps

1. **First run the tests.** Check repo docs and, if present, `~/.flow/<repo>/profile.md` (`<repo>` is the folder name above `git rev-parse --git-common-dir`, for repo rules and `Checks:` commands) and `~/.flow/domains.md` (matching domain skills and rules; ignore any `block:` line whose block was retired by ADR 0186). Before editing any file, run the repository's documented test command (such as `scripts/dev.sh check` or its quick unit check) to establish a known baseline. Record the command and result in the task file.
2. **Frame and align.** Confirm the assigned repo and branch. For non-trivial changes, shape the fewest-parts design per [references/simplest-design.md](references/simplest-design.md). Run Align from `<kit root>/skills/pair-programming/SKILL.md` for any unresolved direction-changing choice (public API, data/state ownership, dependency, failure policy, blast radius, rollout, or irreversible action). Ask the owner to choose `pair` or `auto` mode unless already named; start `auto` mode only on explicit owner words.
3. **Build.**
   - **`pair` mode:** hand off the build chunks to `<kit root>/skills/pair-programming/SKILL.md` (one approved diff at a time, keeping all task state and chunk logs in `tmp/pair/<YYYY-MM-DD>-<slug>.md`), then continue directly at step 4 after the last behavior.
   - **`auto` mode:** build in small checked units per [references/build-rules.md](references/build-rules.md), without stopping after approval up to a push, PR, or irreversible action.
   - Use Red/Green TDD (`<kit root>/skills/tdd/SKILL.md`) whenever a cheap local test fits: failing test first, confirm red, smallest fix, confirm green.
   - When touching API payloads, data models/queries, retries/deadlines, quotas/limits, authorization, or new dependencies/tools, apply `<kit root>/blocks/engineering-standards/SKILL.md`.
   - Prove every changed behavior on the real code per `<kit root>/blocks/prove-it-works/SKILL.md`.
4. **Walkthrough and independent review.**
   - Run the repository's full relevant verification suite and record the observed output.
   - Run `<kit root>/skills/code-review/references/check.md` (`review_check.py`) on `$(git merge-base <default> HEAD)..HEAD` with fresh seats until `03-verdict.md` reports `Status: done` and `Verdict: APPROVE` on `HEAD`. On `NEEDS DISCUSSION` (asks only the owner closes) or the 3-round cap, stop and bring the open rows to the owner per `check.md`. If this session cannot start seats, stop and report `blocked: needs review seats: <base>..<head>` (`<kit root>/blocks/subagent-brief/SKILL.md`).
   - For a substantial diff at delivery in `auto` mode, apply `<kit root>/skills/code-review/references/cleanup.md` before final review.
5. **Deliver.**
   - Map each acceptance criterion to the observed command/result that proves it, and name any remaining limit.
   - On non-trivial changes, include a short linear walkthrough in the reply (key files and control flow in reading order) so the owner keeps a clear mental model without cognitive debt.
   - Land via `swarm task land` (which enforces the `APPROVE`-on-`HEAD` gate, ADR 0185). Never push or remove a worktree without owner approval (ADR 0151).

## Guards

- Keep no second plan file: use `tmp/work/<YYYY-MM-DD>-<slug>.md` in `auto` mode or `tmp/pair/<YYYY-MM-DD>-<slug>.md` in `pair` mode as the single durable record across compaction and resume.
- A build or lint pass alone does not prove behavior; cite real test/command output per `<kit root>/blocks/prove-it-works/SKILL.md`.
- Do not write or edit `03-verdict.md` by hand; only `review_check.py verdict` writes verdicts.
