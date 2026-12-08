---
status: accepted
date: 2026-12-08
deciders: [user]
related: ["0124", "0151", "0170", "0173", "0177"]
informed-by:
  - 'council 2026-12-08-agent-todo-list: GO-WITH-CHANGES, unanimous on the verdict, 2-1 on S2b and S6'
  - 'owner, 2026-12-08, S2b: "A. Close or withdraw each item first; --force does not pass this guard (recommended)"'
  - 'owner, 2026-12-08, S6: "Yes, require a reason; it shows in the panel (recommended)"'
---

# 0183. Agents keep owner asks and to-dos in one file per worktree

## Context and Problem Statement

An agent asks the owner something, or hands a to-do to a worker, and the turn ends. In a later
turn nothing records the ask, so it gets lost. The project board (ADR 0124) is project-wide and
append-only. "Needs you" (ADR 0170) holds only chats that wait for an answer now. The research
shows that the failure is capture and closure, not storage.

## Decision Outcome

- **File.** Each worktree keeps `tmp/todo.md` with a `## For you` and a `## For agents` section.
  Each item has an id, its text, its author, and its date. The author is `SWARM_AGENT_ID`; outside
  swarm it is `agent` in an agent CLI's shell and `owner` elsewhere. A done item stays, so an id is never
  used again.
- **CLI.** `swarm todo add --for <you|agents> <text>` prints `#<id>`. `swarm todo done <id>
  <reason>` closes an item. `swarm todo list [--json]` prints the items with their age. Only the
  CLI writes the file.
- **Lock.** A write takes a file lock on `tmp/todo.lock` and replaces the file atomically.
- **Guard (S2b = A).** `swarm task drop`, `swarm task sweep`, and the app's Delete workspace refuse
  a worktree with open For-you items and list them. A failed read counts as open. `--force` (ADR 0173) does not pass this guard:
  close each item, or record the owner's withdrawal as its reason, first. Sweep never forces.
- **Required reason (S6).** `done` refuses an empty reason. The reason shows in the panel.
- **To do tab.** The workspace panel gets a read-only "To do" tab, read through a GET route with
  the workspace checks. It shows plain text, and the count shows inside the panel.
- **Rule owner.** The kit block `blocks/todo-list/SKILL.md` owns when to add and close an item. The
  app contracts and the swarm-orchestrator and swarm-voice skills point to it. The question tool
  stays the way to get an answer (ADR 0177); the list records the ask.
- **Cut.** No tick in the app, no count chip, no side effect in `swarm finish`, and no board or
  Flow link.
- **Trial.** After landing, take one real owner ask and one delegated item through a later turn.
  Compare the list with the real ask, answer, and result.

## Consequences

- Good, because an owner ask and a delegated to-do outlive the turn, and the app shows them.
- Good, because a worktree with an open owner ask is not removed by mistake.
- Bad, because an agent can close or withdraw an owner item to pass the guard. The reason and the
  author make this visible, but do not stop it.
- Bad, because no source shows that a capture or closure aid works, so the trial is the only check.
