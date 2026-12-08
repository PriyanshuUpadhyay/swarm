# Flow state contract, version 1

This file and the three part files in `state/` own the shape of the Flow state folder and of the
Flow page API. Tracks A, B and C of wave 1 build against it (plan:
`~/.swarm/reports/2026-11-30-board-and-final-flow/final-plan.md`, section "Parallel order"). A later stage may add a field or a kind. It does not rename or remove a
version-1 field without an owner-approved change to this contract.

No release holds the stage-0 shapes (`git tag --contains 050f8011` is empty), so version 1 replaces
them with no migration.

Phase 3 (owner decision m24, defaults 1-8 A) adds the setup panel, the owner's push answer,
ask-first requests and "Start again"; it adds files, fields, kinds and routes only.

Wave 2 (owner decision of 2026-12-02 on the wave-2 align round and council) adds the kill switch,
"Resolve", Keychain secrets, the task tree and Paperclip reads by `swarm serve`. Track E (stage 1)
and track F (stage 2) build against this revision. The new parts keep version 1: they add fields,
kinds, files and routes, and change only the rules that the decision names.

## Rules for all files

- **Folder.** `DIR` is `<swarm root>/flow/`, where `<swarm root>` is `$SWARM_HOME` or `~/.swarm`.
  `swarm serve` uses its resolved root, so a dev root stays apart from the owner's state.
  `flow-wrap`, `flow-watchdog`, `flow-receiver` and `flow-proxy` take `--state-dir DIR`.
- **JSON files** are written with a temp file and a rename. A file with more than one writer is
  changed only under its lock file, with the 10 s wait of stage 0 (Change 9); a run's lock
  (`runs/<run_id>.lock`) waits 30 s, longer than the kill switch holds it for a box sweep
  ([`state/agent-user.md`](state/agent-user.md)) and a group stop. No lock is held
  across an HTTP call, except two locks that guard no file data: `kill-switch.lock`
  ([`state/runs.md`](state/runs.md#stoppedjson-and-stop-claims), `stopped.json`) and
  `paperclip-auth.lock`, which `flow-watchdog paperclip-auth` holds for its whole run and takes
  with no wait ([`state/proxy.md`](state/proxy.md)).
- **Unknown fields.** A writer that changes a record keeps the fields it does not know.
- **Times** are whole seconds in fields that end in `_unix_secs`. Process markers such as
  `wrapper_start_marker` are opaque values, not times.
- **No secret** goes in any file: no key, token, signing secret, message body, or environment value.
- **Missing and unreadable.** A missing file has the meaning that its section gives. An unreadable
  file (bad JSON, no permission) is never read as "missing": the wrapper and the receiver fail
  closed (they start nothing), and the page marks that part unavailable.
- **One owner of the format.** The `paperclip-flow` library has the readers and the shared writers.
  `swarm serve` calls the library and does not parse these files itself. The same holds for
  Paperclip answers: serve calls the library's Paperclip reader.

## Files

| File | Writers | Readers | Track |
|---|---|---|---|
| `config.json` | the owner by hand, or serve setup under `config.lock` | wrapper, kill switch, page, flow-proxy, `flow-watchdog paperclip-auth`, serve setup | A, E, F, Phase 3 |
| `setup.lock` | serve setup, held across one whole setup action; a second action gets 503 | none | Phase 3 |
| `config.lock` | serve setup, the one writer of `config.json` and `receiver.json` in swarm ([`state/page-api.md`](state/page-api.md), Setup) | none | Phase 3 |
| `runs/<run_id>.json` | wrapper, watchdog (under `runs/<run_id>.lock`) | wrapper, watchdog, receiver, page, flow-proxy | A |
| `runs/<run_id>.json.settled` | wrapper or watchdog, the first to claim the run | receiver, page, flow-proxy | A |
| `runs/<run_id>.json.invalid` | watchdog (stage-0 Change 13, no change) | none | A |
| `runs/<run_id>.issues` | flow-proxy ([`state/proxy.md`](state/proxy.md)) | flow-proxy | Phase 2 |
| `needs-you.json` (+ `needs-you.lock`) | wrapper, watchdog, receiver, serve | page | shared code |
| `push-answers/<run_id>.json` | `flow-watchdog approve-push` and `refuse-push`; serve writes the first claim, and `failed` when its flow-watchdog ends before it takes the claim over ([`state/push.md`](state/push.md), Push answer) | page, serve | Phase 3 |
| `push-answers.lock` | serve and flow-watchdog, around each read and write of a push answer | none | Phase 3 |
| `restarts/<run_id>.json` | Start again (serve) ([`state/owner-actions.md`](state/owner-actions.md)) | Start again | Phase 3 |
| `stopped.json` | kill switch (Stop writes it, Turn on removes it) | wrapper, receiver, kill switch, page | A, C, E |
| `stop-claims/<run_id>.json` | kill switch | wrapper, watchdog | A, E |
| `kill-switch.lock` | kill switch (Stop and Turn on) | none | E |
| `wake-resolutions/<source>-<delivery_id>.json` | Resolve (serve, `flow-watchdog resolve`) | receiver, which removes it, and page | E |
| `watchdog.json` | watchdog | page | A |
| `receiver.json` | the owner by hand, or serve setup under `config.lock` | receiver, serve setup | C, E, Phase 3 |
| `receiver.lock` | receiver (one receiver for each state folder) | none | C |
| `events.jsonl` | receiver | receiver, page | C |
| `sources.json` | receiver | page | C |
| `publish.lock` | wrapper | wrapper | stage 0, no change |
| `homes/<run_id>/home`, `homes/<run_id>/tmp`, `homes/<run_id>/work`, `homes/<run_id>/out.bundle`, `homes/<run_id>/bundle.err`, `homes/<run_id>/publish` | wrapper makes them before its locks (`work` is its copy of the trusted clone), holds `homes/<run_id>` with a lock on the folder, and removes it when the run settles; watchdog removes the folder of a run with no active record that no wrapper holds; the agent writes inside `home`, `tmp` and `work`, and the bundle step in the agent profile writes `out.bundle` and `bundle.err`; the push writes inside `publish`; the agent user `_flowagent` empties `home`, `tmp` and `work` before the owner removes the rest | the owner owns every folder that the wrapper makes; the agent user owns what it makes inside `home`, `tmp` and `work`, through ACL rights, and may only pass through the run folder; `out.bundle`, `bundle.err`: the wrapper; `publish`: the push | Phase 1, 1c |
| `paperclip-auth.lock` | `flow-watchdog paperclip-auth` (one run at a time) | none | Phase 2 |

The kill switch and Resolve are library code in `paperclip-flow`. `swarm serve` and the owner
commands `flow-watchdog --state-dir DIR stop | turn-on | resolve` call the same functions.

The sections of each file are in four part files:

- [`state/runs.md`](state/runs.md): `config.json`, the run file, `needs-you.json`,
  `stopped.json` with `stop-claims/` and the kill switch, and `watchdog.json`.
- [`state/owner-actions.md`](state/owner-actions.md): Start again with `restarts/`, and ask-first
  requests.
- [`state/boundary.md`](state/boundary.md): the agent boundary, with `homes/<run_id>`.
- [`state/agent-user.md`](state/agent-user.md): the agent user `_flowagent` that runs each boxed step.
- [`state/account-switch.md`](state/account-switch.md): a claude or codex run that moves to the
  next account at a usage limit.
- [`state/push.md`](state/push.md): the publish step, one fixed push outside the box.
- [`state/receiver.md`](state/receiver.md): `receiver.json` with the Keychain secrets and the routine,
  `events.jsonl` with Resolve, and `sources.json`.
- [`state/page-api.md`](state/page-api.md): `GET /api/flow`, `POST /api/flow/handled`, the kill
  switch and Resolve routes, and the Phase 3 setup, push, ask-first and Start again routes.
- [`state/proxy.md`](state/proxy.md): `flow-proxy`, which reads `config.json` and the run files, and
  `flow-watchdog paperclip-auth`, which writes the Keychain items `swarm-flow-board-key`,
  `swarm-flow-admin-login`, `swarm-flow-read-key`, `swarm-flow-read-login` and
  `swarm-flow-bridge-key`. That file also says how to get a Paperclip
  web sign-in in an emergency.

## Page API in `swarm serve`

The API sends only the fields that [`state/page-api.md`](state/page-api.md) names. A new field on disk
is not sent until that file names it.

## Not in version 1

- **PR state** (stage 3b).
- **A `flow-tree` command** for the lead, loop detection between children, and a Linear URL on a
  tree (wave-2 decision; stage 3a chooses the lead's tool).
- **Counts over all runs** and run lookup by ID (stage 4).
- **Trim** of `events.jsonl` and of settled run files.

## Shared example folder

`paperclip-flow/tests/fixtures/state/` holds one example of each JSON file, with: a working run, a
failed run with its open entry, an older run with an open entry, a superseded entry, a refused start
with no CMD, and a source that is down. Track B builds the page on it. The tests of tracks A and C
check their real written files against it. Its `config.json` holds `tree_task_limit`. Track E adds
a stopped flow with `paperclip_paused` and an open `wake_unknown` entry; track F adds a lead run with
a child run and a `tree_limit` entry.
