---
status: accepted
date: 2026-12-08
deciders: [user]
amends: ["0166", "0170", "0176"]
related: ["0164", "0177"]
informed-by:
  - 'owner, 2026-12-08: "The needs you section in the sidebar needs to go. it can just show that the chat needs me where it''s originally at.. it''s a lot of movement"'
  - 'owner, 2026-12-08: "(Recommended) Amber ! icon + amber \"Needs you\" and the question on line 2"'
---

# 0182. Waiting chats stay in place in the sidebar

## Context and Problem Statement

ADR 0166 placed a "Needs you" group at the top of the sidebar, and ADR 0170 limited it to chats
waiting for an answer (a question or a permission). Even after ADR 0176 fixed project chat order by
start time, moving chats into and out of "Needs you" whenever an agent asks a question or gets an
answer still causes a lot of movement in the sidebar.

## Decision Outcome

The sidebar drops the "Needs you" group. Its section order is "Pinned" when something is pinned,
then the projects in their fixed order, then "N more projects".

- A chat waiting for an answer stays in its original project or "Pinned" list in start-time order.
  As ADR 0176 already guarantees, a waiting chat is active and never folds behind `… N more`, and
  a collapsed project or worktree keeps its aggregated waiting mark.
- In place, a chat waiting for an answer shows its amber waiting mark (`!`), amber "Needs you" on
  line 2, and the cut question beside it (`Needs you · <question>`).
- State changes and usage limits keep their existing in-place treatment: a usage limit keeps its
  amber dot and muted `waiting`, and a blocked chat with no live prompt keeps its amber waiting
  mark and muted `waiting`.

## Consequences

- Good, because rows stay still when an agent asks a question or resumes work.
- Good, because the waiting mark, amber "Needs you", and question preview remain easy to scan
  across projects without duplicating or moving rows.
- Bad, because a waiting chat in a lower project is no longer pulled to the top of the sidebar.
  Keyboard navigation (`⌃⌘W` next blocked) and notifications still reach it.
