---
name: pair-programming
description: "Write code with the user one approved diff at a time. Use when the user says pair, let's pair, or pair with me, or when an implement run builds in pair mode."
---

# Pair programming

Write the code together, one small approved chunk at a time, and commit each finished behavior at once. The user keeps the mental model; the agent does the typing. The kit root, with its `blocks/` and `references/` folders, is two folders up from this skill's folder.

Example. The user says "pair with me: reject an empty phone number in the parser". The branch is 2 commits behind `origin/develop`, which adds `isBlank()` in `src/text.ts`. The first reply asks to rebase. After rebase, one align round asks two defaults and shows the playback block (`Goal:`, `Built:`, `Not built:`, `Acceptance:`). The user answers `1 yes, 2 yes`. Next reply shows one `diff -u` chunk calling `isBlank()` via standalone `cat`. On `approve`, the chunk is applied with `patch`, one test runs, and the behavior commits as `parse: reject empty phone number`. After the last behavior, Verify runs and `review_check` runs.

## One task file per task

Keep one durable task file (`blocks/task-file/SKILL.md`) at `<repo-root>/tmp/pair/<YYYY-MM-DD>-<slug>.md` with:

- `Repository: <absolute path>` of the product repository;
- `Status: active` until the user says done or shipped (stays active through Verify and review so review fixes also land through approved chunks). `swarm guard` (`pair_diff` in `src/guard/walls.rs`) reads `Status: active` to block chained `cat <file>.diff` calls; edit approval is enforced by this skill (and any out-of-repo edit hook);
- `Base: <upstream ref> <short hash>`, `Baseline: <command> -> <result>`, Align record (`## Align`), confirmed playback block (`## Playback`), behaviors (one testable sentence each), and chunk log (number, intent, `file:line`, `approved`/`changed`/`denied`).

On resume, also name the current chunk. Apply loaded agent instructions to user-facing output.

## Base check and baseline tests first

1. **Base check:** find the tracked upstream (else `origin/<default branch>`), run `git fetch`, and check `git rev-list --count HEAD..<upstream>`. If 0, write `Base: <upstream> up to date`. If >0, run `git log --oneline HEAD..<upstream>` and `git diff --stat HEAD...<upstream>`, name commits/helpers touching the task, and ask to rebase or merge via the host question tool before chunk 1 (never rebase unasked). If fetch fails, note it in one line and continue.
2. **Baseline tests:** before chunk 1, run the narrowest relevant test suite and record `Baseline: <command> -> <result>` in the task file.

## Align in rounds

Owns Align for standalone pairs and `implement` (either mode). Read the request, code, and task records first, then ask only unresolved choices that change code behavior. Group independent questions with a recommended default and ask via the host question tool (`yes` accepts all defaults and confirms the playback block; typed text gives corrections).

Start round 1 with the playback block in your own words:

```
Goal: <problem and visible result, 1-2 sentences>
Built: <one line per item, with source or `assumption`>
Not built: <one line per boundary, with source or `assumption`>
Acceptance: <verifiable criteria: start state, action, expected result; quote task text or mark `assumption`>
```

- Every `assumption` line is also a numbered question with that line as its default (except small tasks below).
- Before asking, check all nine direction-changing kinds: accepted behavior, public surface, data/state ownership (and concurrent runs), dependency/substrate, failure policy (timeouts/retries/partial success), blast radius, rollout order, downstream callers, and irreversible action. When any is open, list one line per kind (`settled by <source>` or question number). Ask for a precedent only when none exists in the repo.
- Never ask a question already settled by the request text, an A-line, or current code (state the fact and source in one line instead). Each agent-invented number, size, or limit is a question with that number as default. Ask one question alone when it controls later questions or when asked.
- Record answers under `## Align` as `A1..An`, marked `typed` (user text or `from the request`) or `default` (accepted recommendation resolved to its actual value), citing the owner's message.
- Stop when no open choice can change the behavior list or the user says `enough` (open choices stay recorded and block dependent behaviors). When answers change the block, show the updated block with the behavior list.

**Small task** (no open choice in the nine kinds after reading the code): skip question rounds and show one compact block with the behavior list:

```
Align: no open choice in the nine kinds
Acceptance: "<quoted from task text, or one criterion marked (assumption)>"
Not built: nothing beyond the request
```

In a standalone pair with one behavior and up-to-date base, show this block, the behavior, and chunk 1 in one reply (`approve` accepts all three; `change: <text>` corrects any of them; `deny` accepts nothing). If base is behind, ask only about rebase first.

## Plan first, short

Write 1–7 behaviors in dependency order, each one testable sentence naming its A-numbers (or `request`), the command/click that proves it, and `Standards: <row ids | none>` selected from `blocks/engineering-standards/SKILL.md`. Include usage/help/test with the behavior, not later. Show `default` answers above the list and ask for approval via the host question tool (except single-behavior small tasks).

When `implement` enters `pair` mode, `tmp/pair/<YYYY-MM-DD>-<slug>.md` is the single durable task file (no second `tmp/work/` file); reuse any behaviors and confirmed playback block already recorded there without a second Align exchange. When a cheap local test fits, follow `skills/tdd/SKILL.md` (failing test first) inside the behavior's chunks.

## Chunk loop

Propose one chunk per behavior: up to ~100 related changed lines (code, caller, test together). Split behaviors that need much more than 100 lines rather than walking up tiny chunks. Show three things and stop:

1. one intent line naming each input case handled;
2. exact target `file:line`;
3. a real unified diff: `cp` target to scratchpad, edit the copy, run `diff -u <target> <copy> > <scratchpad>/chunk-<N>.diff` (for new files, diff against `/dev/null`), then run `cat <absolute scratchpad path>/chunk-<N>.diff` as its own standalone shell call (`swarm guard` `pair_diff` blocks chaining it). Do not retype the diff in Swarm app (in a folding terminal CLI, also paste the `cat` output in a `diff` fence).

Scope rules: touch only what the behavior sentence names; ask an unrequested edge case in one line under the diff only if Align left it open. Reuse existing repo helpers; apply `skills/implement/references/build-rules.md` for checked unit order and extraction reasons. Keep edited functions in place (moves, deletes, renames, and merge-conflict resolutions are their own chunks, using `git diff --stat` + file list for deletes/renames).

Ask via the host question tool with choices `approve` and `deny` (typed input is `change: <text>`):

| Reply | Result |
|---|---|
| `approve` | apply yourself with `patch <target> <scratchpad>/chunk-<N>.diff` (no worker; pair mode is an exception to coding-seat routing), run the smallest unit check, prepare next chunk in scratch while checking, show check output in one line (`1 passed`, or `1 passed, <hash>` after behavior commit) + next chunk. On failure: show failure, drop prepared chunk, skip commit, ask `change`/`deny`. |
| `change: <text>` | revise the same chunk and show it again. |
| `deny` | drop the chunk without argument, ask at most one question, then propose the next chunk. |

Exactly one chunk stands in front of the user at a time; never apply before `approve`.

## Commit per behavior and behavior done

Approving a behavior's last chunk is the commit order (do not ask for a commit or message). Commit earlier chunks of the same behavior together as one commit: imperative subject under 60 chars naming file/unit and change; optional 2-sentence body only for cut corners, open risks, or rejected options.

When a behavior finishes and passes, show: (1) one normal input/result example, (2) one failure example, (3) test command and result — then propose the next behavior's first chunk. After the last behavior, go to Verify below — or, inside `implement`, return to `implement` step 4.

## Verify, review, ship

For standalone runs after the last behavior:

1. Run each acceptance criterion on the real build (`blocks/prove-it-works/SKILL.md`), showing short hash, action, and observed output/screenshot, plus a short linear walkthrough on non-trivial changes.
2. Run independent `review_check` (`skills/code-review/references/check.md`) on `$(git merge-base <default> HEAD)..HEAD` until `APPROVE` on `HEAD` (enforced by `swarm task land`, ADR 0185). Each review fix is an approved chunk. If seats cannot start, report `needs review seat: <base>..<head>` and stop.
3. The user ships (or approves `swarm task land`). Keep `Status: active` until the user says done. If Verify/review shows wrong intent, amend the A-line in Align; if code is wrong, propose a fix chunk.

## Guards

- Update the task file after every approved chunk.
- Keep replies to the chunk itself: no progress essays, no restated plan, and show the list/chunk inline rather than a file path standing in for it.
