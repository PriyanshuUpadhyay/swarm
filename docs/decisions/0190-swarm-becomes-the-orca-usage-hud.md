---
status: accepted
date: 2026-12-21
deciders: [user]
amends: ["0087", "0147", "0156"]
related: ["0114"]
informed-by:
  - 'owner, 2026-12-21: agents run in Orca now; retire swarm except the notch usage HUD, fed by Orca accounts and agents'
  - 'owner, 2026-12-21: remove the integration tests that fail on the old account model; use a live check against Orca instead'
---

# 0190. Swarm becomes the usage HUD for Orca

## Context and Problem Statement

The owner's agents run in Orca, the agent host, which keeps its own Claude, Codex and AGY accounts
and knows which account it uses next. Swarm's own account registry, native-home discovery and agent
store no longer describe what runs. The notch HUD is the part of swarm worth keeping, so it must
read Orca.

## Decision Outcome

Chosen: swarm reads Orca through its CLI only (`src/orca.rs`), never its internal files.

- **Accounts.** One `orca account list --json` per process gives the Claude homes, the Codex homes
  (`<Orca data>/codex-accounts/<id>/home`) and each provider's active account. The CLI's own login
  is the account `system` while Orca says it is signed in. A name comes from the email: lowercase,
  `@` becomes `.`, only `a-z0-9._-` stay; a clash gets `-` and the id's first characters. Swarm's
  usage readers read these homes as before; an Orca Claude home keeps its login under Keychain
  service `Claude Code-credentials-<first 8 hex of sha256(home)>`.
- **Active mark.** Accounts and usage meters carry `active` (additive `swarm.usage.v1` field); the
  HUD draws a dot before that row.
- **AGY usage** is Orca's own reading (`rateLimits.antigravityAccounts`), one row per account and
  quota group; a failed Orca read gives reason code `orca_rate_limit_error`.
- **Agents.** `swarm working --json` keeps `swarm.working.v2`, from `orca worktree ps --json`.
  `blocked` and `waiting` both mean the agent needs a person (`orca agent-context --json`), so both
  count as blocked. The HUD polls it every 5 seconds and plays "Glass" for a new wait unless a macOS
  Focus mode is on or the owner checked "Mute sound" in the HUD's menu (stored in the HUD's own
  defaults, since swarm's "Play a sound" setting leaves with `~/.swarm`).
- **No inbox.** The HUD's inbox, popup and chat actions (ADR 0147) are gone, so swarm posts every
  notice banner again.
- **Orca down.** The account read fails: the HUD keeps its last rows with the error, and a refresh
  writes no cache. `working` prints the empty snapshot.
- **Proof.** `scripts/verify-orca.sh` compares swarm's output with Orca's live output (accounts,
  active mark, fresh usage, AGY buckets, working counts) and fails on any difference.
- `scripts/public-safety.sh` lets this repo name Orca; other private words still block.

### Consequences

- Good: the HUD shows the accounts and agents the owner actually uses, with Orca's next pick marked.
- Bad: swarm's own account commands and its integration tests of native homes no longer apply; the
  next step strips the commands that remain.
