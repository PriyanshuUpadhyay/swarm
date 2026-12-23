---
status: accepted
date: 2026-12-23
deciders: [user]
amends: ["0087", "0190"]
related: ["0114"]
informed-by:
  - 'owner, 2026-12-22: show when each plan runs out or resets, full emails, one freshness line instead of a Reading column, more of Orca''s fields'
  - 'owner, 2026-12-23: build the "headroom" design pack (~/design-packs/swarm-hud) in swarm: add email and plan to swarm.usage.v1, refresh re-reads Orca, orange only at 100%, Silkscreen bundled, no day themes, keep the mascot, keep dropping the Codex 30-day window'
---

# 0191. The open HUD shows use per provider, and refreshes through Orca

## Context and Problem Statement

The open card was one table with a column per limit kind for every provider. It named an account
by swarm's name (`ana.example.com`), told each row's age in a Reading column, coloured bars from
80%, and its refresh asked each provider again, once in 300 s. The owner could not see at a glance
when an account runs out before its reset, or whose email a row was. Orca already reads Claude and
Codex usage itself, and on each account list it reads every idle Codex account again.

## Decision Outcome

Chosen: the open card follows the owner's signed "headroom" pack, and swarm takes Orca's readings.

- **Data.** Each meter carries `email` (Orca's), and `plan` now comes from Orca's `planType` for
  Claude and Codex (`max_20x`, `pro`, `free`), both additive `swarm.usage.v1` fields. When Orca's
  reading of a Claude or Codex account is newer than swarm's and Orca calls it `ok`, the account's
  meters are Orca's (`source` `orca_rate_limits`), read through swarm's own parsers. A window that
  resets later than its own length after the reading is refused (Orca names a free Codex account's
  30-day window `session`).
- **Refresh.** The refresh key and menu item read `swarm usage --json` again: one Orca call, no
  provider call, no 300 s wait. Orca then has fresh numbers for idle Codex accounts. An idle Claude
  account and an idle AGY account keep their older reading, which the card marks. Renew still runs
  its own Claude fetch after a renewal.
- **Card.** A block per provider under its own heading, with its own columns, Week first: Claude
  Week and Fable week, Codex and AGY Week and 5-hour. A row shows the email in full (the column fits
  the longest one), its plan or AGY quota group, and per limit "28% USED", ten cells that light as
  the limit is used, and one note: its reset time, a white tag "runs out Sat ~9 PM" when the pace
  fills it before the reset, or an orange tag "back Sun 11:13 AM" when it is full. An old reading
  adds "read 3d ago" in amber. One line at the top says "updated 2m ago · 4 read 4d ago"; the
  Reading column is gone. A Codex account with only its 30-day window says "30-day limit only".
- **Colour.** On the card orange (#ff5a1f) means 100% used and nothing else, and amber (#d9a54a)
  means an old reading. The closed wings keep their 80% and 95% bands (ADR 0114).
- **Type.** Silkscreen (SIL OFL 1.1) sets numbers, headings and tags. It is kept in the binary,
  since the app ships only its executable, and its licence goes into `libexec/NOTICE`.
- **Themes.** The time-of-day themes and the Theme menu are gone; the mascot stays.

### Consequences

- Good: each row says whose it is, what it has used, and when it runs out or comes back.
- Good: a refresh costs one Orca call, so it is never greyed out for minutes.
- Bad: an idle Claude account cannot be refreshed from the HUD until Orca reads idle Claude
  accounts itself; the card shows its age instead.
