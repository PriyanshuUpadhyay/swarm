---
status: accepted
date: 2026-12-09
deciders: [user]
amends: ["0150", "0151"]
related: ["0135", "0145", "0146", "0173", "0183"]
informed-by:
  - 'owner, 2026-12-09: approved moving the APPROVE-on-HEAD review gate into `swarm task land` in every hub, with `--skip-review <reason>` limited to the owner''s terminal (`!agent_shell()`), keeping ADR 0173''s honest-agent guard model'
  - 'owner, 2026-12-09: approved keeping rebased HEAD on `--merge` retry (requiring fresh review or `--skip-review`), checking PR body/comments to deduplicate skip comments and failing on comment error, blocking landing when an unresolved full-range REQUEST CHANGES on HEAD is not superseded by a newer full-range APPROVE, and ignoring untracked `tmp/` in `landing.rs`'
---

# 0185. `swarm task land` requires a completed `review_check` `APPROVE`

## Context and Problem Statement

Before this change, `swarm task land` checked only that the worktree was clean and ahead of the
default branch (ADR 0150). Review enforcement lived only in prompt text inside kit blocks and
dynamic plans, so agents could land commits without an approved review, or after adding unreviewed
commits on top of an older approval.

## Decision Outcome

`swarm task land` (both PR mode and `--merge`) now enforces a completed `review_check` `APPROVE`
gate in Rust (`src/task/review_gate.rs`), checked on both the client (`request`) and the server
(`land`), across every worktree hub:

- **Full-range coverage on `HEAD`:** `tmp/review-check/` must hold completed (`Status: done `),
  non-patch, non-stale review run(s) whose chain reaches current `HEAD` from a base commit on the
  default branch (`default` or `origin/<default>`). Incremental chains matching `check.md` accept
  `Verdict: STALE` only on intermediate links (`target.head != HEAD`), never on `HEAD`.
- **Newest verdict wins, and full-range refusals stay blocking:** If the newest non-patch run on
  `HEAD` did not approve, landing is refused. If a full-range run on `HEAD` did not approve and no
  newer full-range run on `HEAD` approved, landing is also refused even when a newer narrow
  incremental run approved.
- **Owner-only override (`--skip-review <reason>`):** Passing `--skip-review <reason>` bypasses the
  review gate only outside agent shells (`!agent_shell()`), matching `swarm task drop --force`
  (ADR 0173). The reason is non-empty, bound to the requested `HEAD` commit so later commits cannot
  ride an earlier skip, and recorded in the command output, new PR body, or deduplicated PR comment
  (failing if the comment cannot be posted).
- **Rebased `--merge` retry:** If `origin::land` fails after Worktrunk rebases the task branch,
  the rebased `HEAD` stays and retry requires a fresh `review_check` on the new `HEAD` or an owner
  `--skip-review`.
- **Untracked `tmp/` scratch:** `record_chat` adds `/tmp/` to `.bare/info/exclude` for new chat
  worktrees, and `landing.rs` ignores untracked `tmp/` in its clean-tree check so pre-existing
  chats in repos without `/tmp/` in `.gitignore` can land after `review_check` writes its run
  folder.
- **Trust boundary:** Like `swarm task drop --force` (ADR 0173), this is an honest-agent guard;
  `tmp/review-check/` and `landings/` remain writable by the agent process.

## Consequences

- Good: Agents cannot land unreviewed commits or stale reviews from `swarm task land`, even without
  dynamic plan scripts.
- Good: The owner keeps an explicit, audited escape hatch (`--skip-review <reason>`) in their own
  terminal.
- Trade-off: A follow-up commit or rebased `--merge` retry requires an incremental or full
  `review_check` run before landing unless the owner passes `--skip-review`.
