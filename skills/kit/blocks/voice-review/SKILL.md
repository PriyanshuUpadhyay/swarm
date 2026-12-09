---
name: voice-review
description: "Rewrite review findings as short PR comments from the reviewer's voice file. Use when findings become comments that a person will post."
license: MIT
---

## Rules
- Read `~/.review-walk/voice.md` and follow it. It holds how the reviewer writes, from their own past reviews, and stays outside the repo. Do not copy its examples into a repo file, because they are the reviewer's private writing.
- With no voice file, write short plain comments: one clause, a question when the fix is a guess, no praise, no severity labels, and "potential issue, not confirmed:" before an unproved defect.
- Use a file-level comment for a note about the whole file, a repeated pattern, or a reminder. Use a line-level comment for a note about one expression or call.
- Keep each finding's meaning. Change only the words.
- Drop a finding that the reviewer already said in an earlier round or in a pending comment.

## Example
Initial state: a finding says "`fetchAll` runs one query per user in a loop, which may time out for large teams; the same pattern is in `sync.ts`."
Action: rewrite it in the voice file's style.
Result: "lookup in a loop, might time out. batch it. similar patterns too", as a line-level comment on the loop.
