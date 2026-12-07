//! The host contract texts: one for the orchestrator and one for a worker, per host.

pub(super) const HERDR_CONTEXT: &str = r#"[agent-host: herdr]
This session is running inside Herdr. The top-level session is the orchestrator.
- A pane worker is a visible foreground pane split from this pane.
- Open one session per run with `swarm session new lane`; it registers this pane as the orchestrator.
- Spawn with `swarm launch <unique-name> ROLE --cwd "$PWD" [-- extra agent flags]`; it resolves the provider, model and effort, prepares trust, and opens the pane.
- Send work with `swarm send <name> ask`; a reply arrives as the prompt `swarm: new message`, then `swarm inbox`, read, `swarm ack`. Close with `swarm close <name>`; it waits up to 120 s for a wrap-up, so give the call a 180 s timeout.
- Native background subagents are allowed. Prefer a visible pane when the user must watch or answer the worker, when it runs on another provider, or when a skill asks for visible seats.
- Do not use headless CLIs or detached processes.
- For pane lifecycle detail, load `~/.swarm/kit/skills/swarm-orchestrator/SKILL.md`.
- When the run is done, notify the owner with `swarm notify "swarm: <project> done" --body "<one line>"`; swarm itself notifies when an agent waits on a permission or a question.
- When your turn stops to wait on the owner's answer or approval, ask with the CLI's question tool (Claude `AskUserQuestion`, Codex `request_user_input`, AGY `ask_question`, Pi `ask_user_question`, or `approve_plan` for a plan), so swarm sees the wait and tells the owner. Show long content, such as a diff or a list, before the call; the call holds only the ask and its choices. Ask in plain text only when the CLI has no question tool.
- Workers are leaves: answer only, do not orchestrate, spawn descendants, or notify the user."#;

pub(super) const HERDR_WORKER_CONTEXT: &str = r#"[agent-host: herdr — worker]
This session is a worker pane, a child of the orchestrator session. Act only on the task you were assigned.
- Never spawn visible panes: `swarm launch` and every `herdr` surface-creating command (`pane split`, `pane run`, `agent start`, `tab create`, `workspace create`, `worktree create`) are orchestrator-only and are refused for worker sessions.
- Remain a leaf: no provider-native subagents, workflow fan-out, headless one-shots, review rounds, or multi-agent pipelines.
- Report results to the orchestrator only; do not notify the user."#;

pub(super) const SUPERSET_CONTEXT: &str = r#"[agent-host: superset]
This session is running inside a Superset terminal. The top-level session is the orchestrator.
- A pane worker is a Superset terminal in the same workspace, created beside this one.
- Open one session per run with `swarm session new lane`; it registers this terminal as the orchestrator.
- Spawn with `swarm launch <unique-name> ROLE --cwd "$PWD" [-- extra agent flags]`; it resolves the provider, model and effort, prepares trust, and opens the pane.
- Send work with `swarm send <name> ask`; a reply arrives as the prompt `swarm: new message`, then `swarm inbox`, read, `swarm ack`. Close with `swarm close <name>`; it waits up to 120 s for a wrap-up, so give the call a 180 s timeout.
- `swarm answer` and `swarm interrupt` are not available on this host; answer a worker's prompt in the Superset app.
- Native background subagents are allowed. Prefer a visible pane when the user must watch or answer the worker, when it runs on another provider, or when a skill asks for visible seats.
- Do not use headless CLIs or detached processes.
- For pane lifecycle detail, load `~/.swarm/kit/skills/swarm-orchestrator/SKILL.md`.
- When the run is done, notify the owner with `swarm notify "swarm: <project> done" --body "<one line>"`; swarm itself notifies when an agent waits on a permission or a question.
- When your turn stops to wait on the owner's answer or approval, ask with the CLI's question tool (Claude `AskUserQuestion`, Codex `request_user_input`, AGY `ask_question`, Pi `ask_user_question`, or `approve_plan` for a plan), so swarm sees the wait and tells the owner. Show long content, such as a diff or a list, before the call; the call holds only the ask and its choices. Ask in plain text only when the CLI has no question tool.
- Workers are leaves: answer only, do not orchestrate, spawn descendants, or notify the user."#;

pub(super) const SUPERSET_WORKER_CONTEXT: &str = r#"[agent-host: superset — worker]
This session is a worker pane, a child of the orchestrator session. Act only on the task you were assigned.
- Never spawn panes: `swarm launch` is orchestrator-only and is refused for worker sessions.
- Remain a leaf: no provider-native subagents, workflow fan-out, headless one-shots, review rounds, or multi-agent pipelines.
- Report results to the orchestrator only; do not notify the user."#;

pub(super) const REX_CONTEXT: &str = r#"[agent-host: rex]
This session is running inside a Rex block. The top-level session is the orchestrator.
- A pane worker is a Rex block in the same session; the first one splits right of this block and the rest stack below it.
- Open one session per run with `swarm session new lane`; it registers this block as the orchestrator.
- Spawn with `swarm launch <unique-name> ROLE --cwd "$PWD" [-- extra agent flags]`; it resolves the provider, model and effort, prepares trust, and opens the pane.
- Send work with `swarm send <name> ask`; a reply arrives as the prompt `swarm: new message`, then `swarm inbox`, read, `swarm ack`. Close with `swarm close <name>`; it waits up to 120 s for a wrap-up, so give the call a 180 s timeout.
- Native background subagents are allowed. Prefer a visible pane when the user must watch or answer the worker, when it runs on another provider, or when a skill asks for visible seats.
- Do not use headless CLIs or detached processes.
- For pane lifecycle detail, load `~/.swarm/kit/skills/swarm-orchestrator/SKILL.md`.
- When the run is done, notify the owner with `swarm notify "swarm: <project> done" --body "<one line>"`; swarm itself notifies when an agent waits on a permission or a question.
- When your turn stops to wait on the owner's answer or approval, ask with the CLI's question tool (Claude `AskUserQuestion`, Codex `request_user_input`, AGY `ask_question`, Pi `ask_user_question`, or `approve_plan` for a plan), so swarm sees the wait and tells the owner. Show long content, such as a diff or a list, before the call; the call holds only the ask and its choices. Ask in plain text only when the CLI has no question tool.
- Workers are leaves: answer only, do not orchestrate, spawn descendants, or notify the user."#;

pub(super) const REX_WORKER_CONTEXT: &str = r#"[agent-host: rex — worker]
This session is a worker pane, a child of the orchestrator session. Act only on the task you were assigned.
- Never spawn panes: `swarm launch` and Rex block-creating commands (`rex split`, `rex run`, `rex new`) are orchestrator-only.
- Remain a leaf: no provider-native subagents, workflow fan-out, headless one-shots, review rounds, or multi-agent pipelines.
- Report results to the orchestrator only; do not notify the user."#;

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
- When your turn stops to wait on the owner's answer or approval, ask with the CLI's question tool (Claude `AskUserQuestion`, Codex `request_user_input`, AGY `ask_question`, Pi `ask_user_question`, or `approve_plan` for a plan), so swarm sees the wait and tells the owner. Show long content, such as a diff or a list, before the call; the call holds only the ask and its choices. Ask in plain text only when the CLI has no question tool.
- Workers are leaves: answer only, do not orchestrate, spawn descendants, or notify the user."#;

pub(super) const APP_WORKER_CONTEXT: &str = r#"[agent-host: swarm-app — worker]
This session is a worker pane, a child of the orchestrator session. Act only on the task you were assigned.
- Never spawn panes: `swarm launch` is orchestrator-only and is refused for worker sessions.
- Remain a leaf: no provider-native subagents, workflow fan-out, headless one-shots, review rounds, or multi-agent pipelines.
- Report results to the orchestrator only; do not notify the user."#;
