---
status: accepted
date: 2026-12-23
deciders: [user]
amends: ["0087", "0190"]
related: ["0114"]
informed-by:
  - 'owner, 2026-12-22: show when each plan runs out or resets, full emails, one freshness line instead of a Reading column, more of Orca''s fields'
  - 'owner, 2026-12-23: build the "headroom" design pack (~/design-packs/swarm-hud) in swarm: add email and plan to swarm.usage.v1, refresh re-reads Orca, orange only at 100%, Silkscreen bundled, no day themes, keep the mascot, keep dropping the Codex 30-day window'
  - 'owner, 2026-12-24: do not rely on swarm''s own usage reads or the provider CLIs; use Orca''s signed-in accounts, not the CLI home; refresh through Orca, then choose; reach Orca''s refresh through its socket, and re-plumb it if it breaks'
  - 'owner, 2026-12-28: a failed read keeps Orca''s old numbers as stale; no gap between refreshes; the card fits the screen; the web sign-in step counts the CLI login; no bare provider key in the OpenUsage export; keep the unused v1 reason codes; leave the old usage files in ~/.swarm'
---

# 0191. The open HUD shows use per provider, and refreshes through Orca

## Context and Problem Statement

The open card was one table with a column per limit kind for every provider. It named an account
by swarm's name (`ana.example.com`), told each row's age in a Reading column, coloured bars from
80%, and its refresh asked each provider again, once in 300 s. The owner could not see at a glance
when an account runs out before its reset, or whose email a row was. Orca already reads Claude,
Codex and AGY usage for the accounts it manages, and its own app can ask it to read them again
(`accounts.list` with `refreshProvider`), but its CLI cannot.

## Decision Outcome

Chosen: the open card follows the owner's signed "headroom" pack, and every usage number is
Orca's.

- **Data.** Usage comes from Orca's own reads only (`source` `orca_rate_limits`). Swarm no longer
  calls the Claude usage API, the Codex app-server or `agy usage`, and keeps no usage file. The
  accounts are Orca's; the CLI's own home (`system`) has no usage row, though `swarm run --account
  system` still works. An account takes Orca's top reading only when Orca names it as the account
  read. Accounts of one login (email and organization) show once, under the first one Orca could
  read; the account list, the usage output and the automatic pick share that one rule. An account
  Orca has not read says "Not read yet". After a failed read, the windows Orca kept stay as old
  readings, so one failed read does not take an account out of the automatic pick; with none kept,
  as for a signed-out account, the account shows Orca's error. Each meter carries `email` and `plan`
  (Orca's `planType`), additive `swarm.usage.v1` fields. Orca names a free Codex account's 30-day
  window `session`, so for a `free` plan it is the month, and the card says "30-day limit only".
- **Refresh.** `swarm usage --refresh` asks Orca to read again. Orca's CLI has no refresh, so swarm
  sends `accounts.list` with `refreshProvider` on Orca's local socket, with the token from
  `orca-runtime.json`, as Orca's own app does. This amends ADR 0190's rule that swarm reads Orca
  only through its CLI, for this one call. Orca then reads every Claude and Codex account it
  manages, and the active AGY account (it does not wait for an idle one). The refresh key and menu
  item refresh all three providers at once, with no wait between two presses, which ends ADR 0087's
  300 s limit for the HUD; a failed refresh says why and reads what Orca has. An automatic pick
  first refreshes its provider when any reading is old or missing, then chooses. When that refresh
  fails or leaves a reading old, picks ask for no other one for 5 minutes, since each request makes
  Orca read at once and drop its own retry wait, which could keep a rate limited account limited.
  The refresh key and `--refresh` do not wait. Renew is gone: an account is signed in again in Orca.
- **Card.** A block per provider under its own heading, with its own columns, Week first: Claude
  Week and Fable week, Codex and AGY Week and 5-hour. A row shows the email in full (the column fits
  the longest one; on a screen too narrow for the card, a long email is cut in the middle), its plan
  or AGY quota group, and per limit "28% USED", ten cells that light as the limit is used, and one
  note: its reset time, a white tag "runs out Sat ~9 PM" when the pace fills it before the reset, or
  an orange tag "back Sun 11:13 AM" when it is full. An old reading adds "read 3d ago" in amber. One
  line at the top says "updated 2m ago · 4 read 4d ago"; the Reading column is gone. A Codex account
  with only its 30-day window says "30-day limit only".
- **Colour.** On the card orange (#ff5a1f) means 100% used and nothing else, and amber (#d9a54a)
  means an old reading. The closed wings keep their 80% and 95% bands (ADR 0114).
- **Type.** Silkscreen (SIL OFL 1.1) sets numbers, headings and tags. It is kept in the binary,
  since the app ships only its executable, and its licence goes into `libexec/NOTICE`.
- **Themes.** The time-of-day themes and the Theme menu are gone; the mascot stays.

### Consequences

- Good: each row says whose it is, what it has used, and when it runs out or comes back.
- Good: one source of usage, the same numbers Orca uses to choose accounts, and a refresh that
  reads every Claude and Codex account.
- Bad: the socket call and its reply are Orca's own, not a published interface, so an Orca update
  can break the refresh. The command then fails loudly, the plain read still works, and the call is
  re-plumbed.
- Bad: an idle AGY account can stay old after a refresh; the card shows its age.
- Bad: an automatic pick can wait for Orca's read, up to about 8 s for Codex.
