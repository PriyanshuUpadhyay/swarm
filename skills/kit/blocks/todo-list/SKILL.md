---
name: todo-list
description: "Log an owner ask or agent to-do that outlives the turn with `swarm todo`. Use when you ask the owner, or decide or delegate a to-do."
license: MIT
---

## Rules
- Before you ask the owner something that outlives this turn, run `swarm todo add --for you "<text>"`. Before you decide or delegate a to-do, run `swarm todo add --for agents "<text>"`.
- Put the id (`#N`) that `add` prints in the handoff, the brief, or the ask, so the next turn finds the item. Ids start at 1 in each worktree, so when the reader may work in another worktree, write the worktree too, such as `#3 in wt/fix-x`.
- The list records the ask; it does not replace the question. Ask the owner with the question tool that the agent-host contract names (ADR 0177).
- The chair closes a For-you item with `swarm todo done <id> "<reason>"` after the owner answers or acts. When the owner withdraws the ask, the reason records that withdrawal.
- A worker closes a For-agents item only after it checks the result, and the reason names that check.
- `done` refuses an empty reason. The reason shows in the app's To do tab, so write what closed the item.
- Run `swarm todo list` to see the open items. Do not restate them in a reply.
- Only the CLI writes `tmp/todo.md`. Never edit that file by hand, because the CLI holds a lock and keeps ids unique. When `swarm todo` reports a damaged list, report the error to the owner, who repairs the file.
- A report-only seat does not write the list. It names the to-do in its result, and the chair logs it.
- Keep kit task-file steps and the CLI's own checklist (TodoWrite, `update_plan`) off this list.
- `swarm task drop`, `swarm task sweep`, and the app's Delete keep a worktree that has open For-you items. `--force` does not pass this guard, so close or withdraw each item first.

## Example
Initial state: the chair needs the owner to approve a production push in a later turn, and it gives a flaky test to a worker.
Action: the chair runs `swarm todo add --for you "Approve the prod push"` (prints `#1`) and asks with the question tool, then runs `swarm todo add --for agents "Fix flaky test X"` (prints `#2`) and puts `#2` in the brief. The worker runs the test 20 times and then runs `swarm todo done 2 "test X passes 20 runs"`. The owner approves in a later turn, and the chair runs `swarm todo done 1 "owner approved the push"`.
Result: `swarm todo list` shows both items done with their reasons, and `swarm task drop` no longer refuses.
