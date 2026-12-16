# agent-kit

Workflow skills for coding agents (Claude Code, Codex, Antigravity, pi). Each skill is a folder
with a `SKILL.md` that the agent loads directly when the task matches its description.

## Skills

The plugin ships twelve skills: ten user-invocable workflows and two background skills that serve
swarm panes (ADR 0186). Each skill is self-contained (one hop from `SKILL.md` to its local
`references/` and `scripts/`), plus nine shared cross-skill blocks in `blocks/`.

| Skill | Use |
|---|---|
| `code-review` | Review code, walk a GitHub PR, or run a cleanup pass (`check`, `walk`, `cleanup`) |
| `council` | Debate one pinned question with three independent voices for one recommendation |
| `create-verification-skill` | Interview a repo and generate a local `verify-<app>` live verification skill |
| `implement` | Build one change directly with a plain task file, baseline tests, TDD, and review |
| `pair-programming` | Write code with the user one approved diff at a time (`tmp/pair/*.md`) |
| `research` | Research one question in a short report with checked links and optional wide search seats |
| `root-cause-analysis` | Find why a production issue happened from logs or tables |
| `skill-eval` | Test whether a skill helps: cold check, with/without runs, and blind grade |
| `state-machine-review` | Find the event order that breaks a workflow and verify the smallest fix |
| `tdd` | Decide whether a test is worth adding and keep tests fast and behavioral |
| `swarm-orchestrator` | Background skill: run a swarm session as the parent agent |
| `swarm-voice` | Background skill: act as one child agent in a swarm session |

## Shared blocks

`blocks/` holds only the nine shared cross-skill contracts that multiple skills or runtime hooks
point to: `engineering-standards`, `prove-it-works`, `run-workers`, `subagent-brief`, `task-file`,
`todo-list`, `voice-pr`, `voice-reply`, and `voice-review`.

`swarm-orchestrator` and `swarm-voice` set `user-invocable: false`. They stay available to the
model. Claude Code hides them from its slash menu, as [its skill controls](https://code.claude.com/docs/en/skills#control-who-invokes-a-skill)
specify. Swarm checks this field for its web menu when a provider lists the skill's file path.
pi lists `sourceInfo.path`, and Codex lists `path`. Claude's initialize command list has no file
path, so its own visibility filter and plugin label apply. The web composer uses each command
row's `source`; a file under the Swarm plugin's `skills/` folder gets `swarm` from its manifest.

`references/plan-layout.md` owns execution plan layout. `references/fan-out.md` owns parallel
search/review fan-out rules. `references/explain-formats.md` helps choose a visual when it aids a
comparison, relation, or flow. `references/run-folder.md` owns run placement by kind.

## Install

The kit is one plugin, `swarm`, for Claude Code, Codex, Antigravity, and pi. Each CLI installs the
whole kit, so a skill reaches the kit's `blocks/` and `references/` two folders up from its own
folder. `swarm setup plugin` installs the kit that ships with swarm in each CLI on `PATH` after
you say yes. Run it again after an upgrade to refresh the copies. `swarm doctor` reports stale
copies, and `swarm launch` shows the fix in one line. By hand, from a clone, the kit folder is its
own marketplace:

```sh
claude plugin marketplace add <repo>/skills/kit && claude plugin install swarm@swarm
codex plugin marketplace add <repo>/skills/kit && codex plugin add swarm@swarm
agy plugin install <repo>/skills/kit
pi install <repo>/skills/kit
```

Claude Code shows each skill with the plugin name in front, for example `/swarm:research`; pi shows
`/skill:research`. Claude Code and pi read the local folder in place, so edits reach the next
session. Run the commands above after an edit to refresh the copies in Codex and Antigravity.
The package build stamps both plugin manifests from the kit content in `<repo>/scripts/stamp-kit.py`.
A source checkout keeps its ordinary manifest version and needs no stamp.

Do not link a kit skill folder into an agent's skills folder. A tool reads `../../blocks/` from the
link's own path, not from the kit, so the blocks are not found.

Codex reads `~/.agents/skills` and Antigravity reads `~/.gemini/config/skills`.

## What the skills expect

- Skills that start visible workers (`council`, `research`, `code-review`, `skill-eval`) run them
  through [swarm](https://github.com/PriyanshuUpadhyay/swarm).
- `references/run-folder.md` owns run placement by kind, including repository state, reports, and
  council logs.
- `council` calls `~/.claude/scripts/ensure-council-access.py`, which is not part of this kit yet.

## Public-safety gate

`scripts/public-safety.sh` runs [gitleaks](https://github.com/gitleaks/gitleaks) with
`.gitleaks.toml` plus a private word list that never enters the repo. Enable the pre-commit hook
with `git config core.hooksPath .githooks`.

## License

MIT
