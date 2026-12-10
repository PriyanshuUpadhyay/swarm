# 0188: Agents ask the owner through Swarm's unified `ask_user_question` tool

- **Status:** accepted
- **Tier:** 2
- **Date:** 2026-12-10
- **Amends:** 0177, 0184
- **Refs:** 0029, 0154, 0170

## Context

Under ADR 0177 and ADR 0184, each CLI asked the owner through its own built-in question tool
(`AskUserQuestion`, `request_user_input`, AGY `ask_question` over ACP `elicitation/create`, or
Pi's `ask_user_question`). Multi-question turns were slow (each step and multi-select toggle needed
a server round-trip, and ACP intermediate steps stalled `ListingCache` for up to 10 s), each CLI
supported a different subset of single-choice / multi-select / free-text options, and not every
question offered a custom typing box.

## Decision

Swarm exposes one unified question tool, `ask_user_question`, through a stdio MCP server
(`swarm mcp`) and a blocking CLI helper (`swarm ask`), backed by the shared request-folder handoff
in `src/handoff.rs` and `src/question/files.rs`:

- **AGY (ACP):** `acp_rpc.rs` stops advertising ACP `elicitation` capability and registers the
  `swarm` MCP server in `session/new` and `session/resume`, setting `SWARM_QUESTION_MCP=1` on the
  ACP child. Non-ACP AGY panes keep their native `ask_question` path.
- **Claude:** `bus/launch.rs` passes `--disallowedTools AskUserQuestion`, pre-allows
  `mcp__swarm__ask_user_question`, and attaches `--mcp-config` before single-value `--settings`.
- **Codex:** `bus/launch.rs` registers `mcp_servers.swarm` with `env_vars` forwarding
  (`SWARM_HOME`, `SWARM_SESSION_ID`, `SWARM_AGENT_ID`) and a 24 h `tool_timeout_sec`.
- **Pi:** `src/bus/pi_live.ts` delegates `ask_user_question` to `swarm ask` inside Swarm sessions
  and falls back to Pi's native dialogs outside Swarm.
- **Guard and contract:** `src/guard/walls.rs` denies native question tools inside Swarm sessions
  whenever Swarm's MCP tool is wired; `src/host/contracts.rs` instructs chairs to call
  `ask_user_question`.
- **UI:** `StructuredPromptCard` renders all questions in one stepped tab card with 0 ms local tab
  switching, multi-select checkboxes, an always-available `"Or type your own answer…"` box on every
  choice question, and one `POST /api/chat/answer` (`--answers`) submit that wakes the coordinator
  immediately.

## Consequences

- Every CLI inside Swarm gets identical single-choice, multi-select MCQ, free-text, and
  multi-question UX with sub-100 ms submit and clear latency.
- Single-question single-choice prompts still populate flat `Prompt.choices` so SwarmHUD can answer
  with one click; multi-question, MCQ, and free-text prompts open the full stepped card in the chat.
- Standalone sessions outside Swarm (`SWARM_SESSION_ID` unset) and non-ACP AGY panes keep their
  native question tools untouched.
