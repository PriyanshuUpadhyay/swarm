---
name: voice-reply
description: "Write the final answer to the owner by the session's reply rules. Name failed or skipped steps. Use when the last step writes to the owner."
license: MIT
---

## Rules
- Apply the owner's reply rules to the final answer.
- When the session loaded no reply rules, say so in the reply, and write in plain words.
- Take each result from its step file. Name each step that failed or was skipped, with its output. Report a partial result as partial.

## Example
Initial state: the steps found that the theme lives in `src/theme.ts` and added dark tokens, and the 375 px screenshot shows a white header.
Action: write the reply by the loaded reply rules.
Result: the reply says that dark mode works except the header at 375 px, and names that open item with the screenshot path.
