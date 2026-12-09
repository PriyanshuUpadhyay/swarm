---
status: accepted
date: 2026-12-09
deciders: [user]
amends: ["0120", "0131", "0159"]
related: ["0099", "0140", "0177", "0180"]
informed-by:
  - 'owner, 2026-12-09: "swarm with agy is still having issues. see if there is a way to translate the live stream of tokens structured to structured rather than reading the pty. coz it''s very unreliable right now"'
  - 'owner, 2026-12-09: "If it provides the same support as the CLI, we don''t have a problem with it." and "let''s test it first yeah then do it"'
  - 'live probes on agy 1.5.27 (2026-12-09): verified session/new, session/resume, session/set_model, session/set_config_option, live agent_thought_chunk/agent_message_chunk streaming, elicitation/create (single, multi-select, multi-question, write-in), session/request_permission, mid-turn steering, session/cancel, PreInvocation injectSteps, PostToolUse/Stop hooks, invoke_subagent wake-ups, and shared transcript.jsonl'
---

# 0184. AGY chats on the PTY host run over ACP

## Context and Problem Statement

Reading AGY's terminal screen is unreliable. AGY's TUI buffers assistant text until turn end (ADR
0131), so live streaming shows only a Braille spinner row. Interactive prompts such as
`ask_question` with `Write-in...` draw extra lines between the choices and footer, causing the
screen parser to fall back to the raw PTY screen card (ADR 0159).

Live probes on `agy` 1.5.27 show that `agy acp` (Agent Client Protocol over JSON-RPC stdio) boots
the same Antigravity engine as the CLI, writes the same `transcript.jsonl`, fires the same
`hooks.json` (`PreInvocation`, `PreToolUse`, `PostToolUse`, `Stop`), inherits `SWARM_*`
environment variables, streams incremental thought and answer chunks, handles mid-turn steering and
`session/cancel`, forwards subagent wake-ups and prompts, and exposes structured
`elicitation/create` and `session/request_permission` dialogs.

## Decision Outcome

AGY agents launched on `swarm pty host` (both chairs and child workers under the shipped
`tmux-swarm` adapter when tmux is not selected) run `agy acp` inside `swarm pty host` instead of a
TUI shell on a PTY.

- One detached host per chat: `swarm pty host` holds both PTY children (`Hosted`) and ACP children
  (`AcpChild`) behind the same per-session Unix socket and `pty:<session>:<n>` pane ID. Chairs and
  mixed-provider child workers still share one host and survive `swarm serve` restarts (ADR 0131).
- Structured live stream: the ACP reader thread writes streaming `{thinking, text}` updates to
  `runs/<session>/<agent>.live`, which `swarm serve` reads in place of `capture`, matching Pi's
  structured live row (ADR 0131). `transcript.jsonl` stays the durable record (ADR 0099).
- Structured state, questions, and approvals: `swarm pty host` answers `Status` with the exact
  `AgentState` and structured `Prompt` from pending `elicitation/create` or
  `session/request_permission` RPCs, and answers them over JSON-RPC via `Answer` (including
  multi-question stepping, multi-select toggles, and `qN_other` write-in answers) with zero screen
  reads or key presses.
- Structured prompts and cancellation: `ring` / `swarm type` sends `session/prompt` directly (no
  input-box wait, 500 ms paste delay, or Enter retries); `interrupt` sends `session/cancel` and
  cancels any pending dialog.
- Session ID on launch: `session/new` or `session/resume` returns the AGY conversation ID
  immediately, so launch records `chair_id` before the first turn.
- Debug attach: `swarm pty attach` (`Cmd+J`) streams a read-only formatted ACP event log and prints
  the `agy -r <sessionId>` command for opening the conversation in a terminal.
- Scope boundary: AGY on explicit tmux mode, custom/fake adapters, and Claude, Codex, and Pi stay
  on their existing PTY paths.

## Consequences

- Good: AGY chats stream live thoughts and answer tokens smoothly instead of showing only a
  spinner.
- Good: `ask_question` (including write-in, multi-select, and multi-question) and tool permission
  prompts render as structured cards and never fall back to the raw PTY screen card.
- Good: zero SQLite schema changes, zero new crate dependencies, and existing `transcript.jsonl`,
  subagent drawers (ADR 0140), hooks, and guards keep working unchanged.
- Bad: `Cmd+J` has no interactive AGY TUI pane; TUI-only overlays (`/config`, `/rewind`, `/btw`)
  and `--remote-agent` are not available in ACP mode.
