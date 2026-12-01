---
status: accepted
date: 2026-12-01
deciders: [user]
amends: ["0166"]
related: ["0164"]
informed-by:
  - 'owner: "there is an unnecessary reordering in the sidebar of items that are present inside a workspace whenever they change. They change based on the recency of the item that is done there, which is annoying when there are multiple chats ongoing and they update every few seconds."'
  - 'chair: "A: sort by start time, newest first. A new chat goes to the top, and after that a row never moves."'
  - 'owner: "A: start time, newest first (recommended)"'
  - 'owner: "A: unread chats never fold (recommended)"'
  - 'owner: "A: the open chat never folds (recommended)"'
  - 'owner: "A: only the open chat stays in view, nothing else moves (recommended)"'
  - 'owner: "A: it stays active until you open another chat (recommended)"'
  - 'owner: "A: marks stay on the active chat''s row (recommended)"'
  - 'owner: "A: carry the marks only when no other row does (recommended)"'
---

# 0176. Sidebar chats keep their start order

This replaces "Each active chat is one row, newest first" in ADR 0166, where newest meant the
last message.

The chats of a project sort by the time the chat started, newest first. A new message does not
move a row, so a list with several working chats stays still. The chats in "Needs you" use the
same order. A new chat goes to the top. A chat that continues another keeps the start time of the
first one. Ties sort by the chat key.

"Needs you", "Pinned", and the fold after five rows stay as ADR 0166 says. In a project or
"Pinned" list, a working, waiting, failed, unread or open chat is never folded, so a chat that
started early stays in view while it needs a look and while it is open. "Needs you" still folds
after five.

The open chat shows even when it is not active, but it does not count as active: opening a chat
moves no project and adds no workspace row. It joins its worktree's rows in start order, under the
workspace row that the active chats place. A chat that was unread when it was opened stays active
until another chat opens, also after its tab closes. When another chat opens, it can fold. While
"Show all" is off, the worktree marks stay on an active row of the worktree, and the open chat
carries them only when no other row stands for its worktree. A worktree whose only row in view is
the open chat gets no workspace row. With "Show all" on, the first row of the worktree carries the
marks, as before.

Home "Recent work" and the ⌘K palette keep their order by last activity.
