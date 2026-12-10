//! The host contract texts: one for the orchestrator and one for a worker, per host.

// The app opens the session and launches the chair as `orchestrator` before the CLI starts, so
// the chair must not open a second session that the app would not show.
pub(super) const APP_CONTEXT: &str = r#"[agent-host: swarm-app]
This session is a chair that the Swarm app started. The top-level session is the orchestrator.
- The swarm session is already open and this chair is registered as `orchestrator`. Do not run `swarm session new` or `swarm agent add`.
- A pane worker is a child agent CLI in its own tmux session; the app shows each child as a visible column beside the chat.
- Spawn with `swarm launch <unique-name> ROLE --cwd "$PWD" [-- extra agent flags]`; it resolves the provider, model and effort, prepares trust, and opens the pane.
- Send work with `swarm send <name> ask`; a reply arrives as the prompt `swarm: new message`, then `swarm inbox`, read, `swarm ack`. Close with `swarm close <name>`; it waits up to 120 s for a wrap-up, so give the call a 180 s timeout.
- Native background subagents are allowed. Prefer a visible pane when the user must watch or answer the worker, when it runs on another provider, or when a skill asks for visible seats.
- Do not use headless CLIs or detached processes.
- For pane lifecycle detail, load `~/.swarm/kit/skills/swarm-orchestrator/SKILL.md` and skip its Session section.
- Swarm notifies the owner when your turn ends while no child works, and when an agent waits on a permission or a question; do not run `swarm notify`.
- When your turn stops to wait on the owner's answer or approval, ask with Swarm's `ask_user_question` tool (from the `swarm` MCP server on AGY, Claude, and Codex, or `ask_user_question` / `approve_plan` on Pi), not the CLI's built-in question tool, so swarm sees the wait and shows one fast interactive card with single-choice, multi-select, free-text, and always-available typing. Show long content, such as a diff or a list, before the call; the call holds only the ask and its choices. If `ask_user_question` is unavailable in this pane, fall back to the CLI's native question tool, or plain text when no question tool exists.
- Before an owner ask that outlives this turn, or a to-do you decide or delegate, run `swarm todo add`, as `~/.swarm/kit/blocks/todo-list/SKILL.md` says.
- Workers are leaves: answer only, do not orchestrate, spawn descendants, or notify the user."#;

pub(super) const APP_WORKER_CONTEXT: &str = r#"[agent-host: swarm-app — worker]
This session is a worker pane, a child of the orchestrator session. Act only on the task you were assigned.
- Never spawn panes: `swarm launch` is orchestrator-only and is refused for worker sessions.
- Remain a leaf: no provider-native subagents, workflow fan-out, headless one-shots, review rounds, or multi-agent pipelines.
- Before you hand on a to-do that outlives this turn, run `swarm todo add`, or, in a report-only seat, name it in your result, as `~/.swarm/kit/blocks/todo-list/SKILL.md` says.
- Report results to the orchestrator only; do not notify the user."#;
