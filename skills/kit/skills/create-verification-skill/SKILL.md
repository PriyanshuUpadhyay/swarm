---
name: create-verification-skill
description: "Create a repo-specific live verification skill. Use when setting up end-to-end app, UI, or CLI verification for a repo."
---

# Create Verification Skill

Build a repo-local `verify-<app>` skill so any agent can launch, drive, inspect, and tear down the real surface without touching live user data.

The kit root is two folders up from this skill's folder. Proof-ladder rules, test rules, and evidence standards live in `<kit root>/blocks/prove-it-works/SKILL.md`. Scratch and artifact folder placement lives in `<kit root>/references/run-folder.md`. Do not restate those rules in the generated skill; point to them (use the repo-relative path when the repo vendors the kit, or `~/.swarm/kit/...` otherwise).

## 1. Interview the repo, not the user

Read the repository first (build scripts, manifests, server/UI entry points, test suites, design docs, and isolation flags). Ask the user only for facts the codebase cannot answer, such as external credentials or a target device.

Answer five concrete questions from the code:
- **Surface:** What does a real user touch (web UI, desktop app, CLI, HTTP/WS API, daemon)?
- **Run:** What exact command builds and starts it locally with an ephemeral port and scratch data directory?
- **Drive:** Which local driver exercises the surface like a person (Playwright, Playwriter, curl, CLI commands) and what verified selectors, routes, or flags exist in source?
- **Observe:** What signals prove behavior and catch silent failures (error logs, console/page errors, HTTP status codes, screenshots, exit codes)?
- **Isolate:** Can a verification instance run beside a live instance without touching `~/.config`, live databases, or active ports?

If the checkout does not build or start cleanly, fix or report that blocker before writing the skill.

## 2. Generate the repo-local skill

Write `.agents/skills/verify-<app>/SKILL.md` with valid frontmatter (`name: verify-<app>` and a `description:` under 160 characters with `Use when` in the first 120 characters). When the repo also uses `.claude/skills/`, add a relative symlink `.claude/skills/verify-<app> -> ../../.agents/skills/verify-<app>` and a one-line pointer in `AGENTS.md`.

Include exactly six operational sections grounded in real repo commands and selectors (no placeholders):
1. **Isolation:** Exact env scrubs, scratch home/data dir, and forbidden live ports or state paths.
2. **Doctor:** One read-only preflight command checking toolchain, build freshness, and driver binaries.
3. **Launch:** Exact commands to seed synthetic fixtures (never live user data) and start the local surface.
4. **Drive:** Real routes, readiness signals, viewports/themes, and verified selectors or API/CLI recipes from the repo.
5. **Evidence:** Where to save screenshots/logs under `<repo-root>/tmp/verify-<app>/`, what error logs must stay empty, and visual/assertion checks.
6. **Cleanup:** Exact commands to stop spawned processes, delete scratch homes, and confirm zero leftover listeners or tracked edits.

## 3. Prove the generated skill

Run the generated skill's **Doctor**, **Launch**, one real **Drive** check, inspect the saved **Evidence** (open any saved screenshot or log), and run **Cleanup** before reporting done. Record the commands, outputs, and any gap that still needs a human trial.
