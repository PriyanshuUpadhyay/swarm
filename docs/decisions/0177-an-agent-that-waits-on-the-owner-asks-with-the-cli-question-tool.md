---
status: accepted
date: 2026-12-07
deciders: [user]
related: ["0154", "0170", "0175"]
informed-by:
  - 'owner, 2026-12-07: "In pair programming when it asks for approval. it''s the agent blocked on me. it should ask it as a question no? and other places as well"'
---

# 0177. An agent that waits on the owner asks with the CLI question tool

## Context and Problem Statement

Pair programming ended its turn with a plain-text "reply approve, change: <text>, or deny". The
Swarm app saw an idle chat, not a chat that waits on the owner. ADR 0170 says "Needs you" holds
only chats that wait for an answer, so this wait was not in it, and no notice went to the owner.
Other skills also waited in plain text, such as a step-run question and a reference pick.

## Decision Outcome

- The orchestrator host contract (`[agent-host: ...]` in `src/host.rs`) owns the rule. When a turn
  stops to wait on the owner's answer or approval, the agent asks with the CLI's question tool.
  Long content, such as a diff or a list, shows before the call.
- Skills only point to that rule. Pair programming, the step-run reference, and reference analysis
  name "the question tool that the agent-host contract names" at each wait.
- An answer through the question tool counts as the owner's message for the Align record.
- A worker asks its chair, not the owner, so this rule does not apply to it.

## Consequences

- Good, because "Needs you" and notifications see every wait on the owner.
- Bad, because a CLI without a question tool still waits in plain text, and swarm does not see it.
- Bad, because plan review through Plannotator still shows as working. That is a separate fix.
