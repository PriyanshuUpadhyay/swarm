---
status: accepted
date: 2026-12-10
deciders: [user]
amends: ["0177", "0184"]
related: ["0029", "0154", "0170"]
informed-by:
  - 'owner, 2026-12-10: multi-question turns with AGY native ask_question over ACP elicitation were slow and lacked consistent MCQ/typing support'
  - 'owner, 2026-12-10: asked to disable built-in question tools in favor of Swarm own unified tool handling single-choice, MCQ, and free-text with an always-on typing option'
---

# 0189. Agents ask the owner through Swarm's unified `ask_user_question` tool

## Context and Problem Statement

Under ADR 0177 and ADR 0184, each CLI asked the owner through its own built-in question tool
(`AskUserQuestion`, `request_user_input`, AGY `ask_question` over ACP `elicitation/create`, or
Pi's `ask_user_question`). Multi-question turns were slow (each step and multi-select toggle needed
a server round-trip, and ACP intermediate steps stalled `ListingCache` for up to 10 s), each CLI
supported a different subset of single-choice, multi-select, and free-text options, and not every
question offered a custom typing box.

## Decision Outcome

Chosen: expose one unified question tool, `ask_user_question`, through a stdio MCP server
(`swarm mcp`) and a blocking CLI helper (`swarm ask`), backed by the shared request-folder handoff
in `src/handoff.rs` and `src/question/files.rs`:

- **AGY (ACP):** `acp_rpc.rs` omits ACP `elicitation` capability whenever the `swarm` MCP server
  is attached in `session/new` and `session/resume`, while `acp.rs` sets `SWARM_QUESTION_MCP=1`
  on the ACP child. `PendingElicitation` stays in `acp_prompt.rs` as a fallback when no MCP server
  is attached (for example older `acp.json` configs without `swarm_bin`) or if an older `agy`
  still sends `elicitation/create`. Non-ACP AGY panes keep their native `ask_question` path.
- **Claude:** `bus/launch.rs` passes `--disallowedTools AskUserQuestion`, pre-allows
  `mcp__swarm__ask_user_question`, and attaches `--mcp-config` before single-value `--settings`;
  `cli/spawn.rs` exports `SWARM_QUESTION_MCP=1`.
- **Codex:** `bus/launch.rs` registers `mcp_servers.swarm` with `env_vars` forwarding
  (`SWARM_HOME`, `SWARM_SESSION_ID`, `SWARM_AGENT_ID`) and a 24 h `tool_timeout_sec`;
  `cli/spawn.rs` exports `SWARM_QUESTION_MCP=1`.
- **Pi:** `src/bus/pi_live.ts` renders the tool name, description, and `inputSchema` from
  `src/question.rs`, delegates `ask_user_question` to `swarm ask` inside Swarm sessions, and falls
  back to Pi's native single-choice/input dialogs outside Swarm.
- **Guard and contract:** `src/guard/walls.rs` denies native question tools inside Swarm sessions
  only when `SWARM_QUESTION_MCP=1` is set (so pre-upgrade running panes and non-ACP AGY panes keep
  their native tools); `src/host/contracts.rs` instructs chairs to prefer `ask_user_question` and
  fall back to the CLI's native tool when unavailable.
- **UI and rollout:** `StructuredPromptCard` renders all questions in one stepped tab card with
  local tab switching (no per-step server round-trip), multi-select checkboxes, an always-available
  `"Or type your own answer…"` box on every choice question, and one `POST /api/chat/answer`
  (`--answers`) submit that wakes the coordinator immediately. Swarm ships CLI, web UI, and HUD
  together (ADR 0048), so paired builds understand `Prompt.questions` and `--answers`;
  single-question single-choice prompts also keep flat `Prompt.choices` populated for one-click
  SwarmHUD answers.

### Consequences

- Good: every CLI inside Swarm gets identical single-choice, multi-select MCQ, free-text, and
  multi-question UX with local tab switching and one final submit round-trip.
- Good: single-question single-choice prompts still populate flat `Prompt.choices` so SwarmHUD can
  answer with one click; multi-question, MCQ, and free-text prompts open the full stepped card in
  the chat.
- Good: standalone sessions outside Swarm (`SWARM_SESSION_ID` unset), pre-upgrade panes without
  `SWARM_QUESTION_MCP=1`, and non-ACP AGY panes keep their native question tools untouched.
- Bad: `PendingElicitation` remains in `acp_prompt.rs` as fallback code until older `agy` binaries
  and `acp.json` configs are retired.
- Bad: an older app build reading a multi-question `q:` prompt from a newer CLI sees empty
  `choices` until the paired app build restarts.

## Links

- Amends: 0177, 0184. Related: 0029, 0154, 0170.
