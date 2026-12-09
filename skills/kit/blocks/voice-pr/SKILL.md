---
name: voice-pr
description: "Draft a PR title and body from the repo template and the author's voice file for owner approval. Use when a task needs PR text."
license: MIT
---

## Rules
- Use the repo's PR template when one exists (`.github/pull_request_template.md`, or a file in `.github/PULL_REQUEST_TEMPLATE/`). Fill each of its sections, and drop none.
- Write in the author's voice. Apply `blocks/voice-review/SKILL.md` for the voice file path and its privacy rule. With no voice file, write short plain sentences.
- The title says the behavior that changed, not the files.
- The body says how the change was tested, with each command and its result, and names what is not verified.
- When the repo has no PR template, add a Before and After pair as evidence, and one risk line: a one-way or two-way door, and the blast radius.
- This is a draft. Opening or editing the PR is an outside write, so it waits for the owner's yes.
- Review comments belong to the `voice-review` block, not here.

## Example
Initial state: the repo has a template with Summary, Testing, and Risk, and the change adds dark mode.
Action: fill the three sections, with `npm test -> 42 passed` under Testing and "Safari not checked" under Risk.
Result: the title "settings page follows the system dark mode" and the body go to the owner as a draft.
