# Flow state contract, version 1

This file owns the shape of the Flow state folder and of the Flow page API. Tracks A, B and C of
wave 1 build against it (plan: `~/.swarm/reports/2026-11-30-board-and-final-flow/final-plan.md`,
section "Parallel order"). A later stage may add a field or a kind. It does not rename or remove a
version-1 field without an owner-approved change to this file.

No release holds the stage-0 shapes (`git tag --contains 050f8011` is empty), so version 1 replaces
them with no migration.

## Rules for all files

- **Folder.** `DIR` is `<swarm root>/flow/`, where `<swarm root>` is `$SWARM_HOME` or `~/.swarm`.
  `swarm serve` uses its resolved root, so a dev root stays apart from the owner's state.
  `flow-wrap`, `flow-watchdog` and `flow-receiver` take `--state-dir DIR`.
- **JSON files** are written with a temp file and a rename. A file with more than one writer is
  changed only under its lock file, with the 10 s wait of stage 0 (Change 9). No lock is held
  across an HTTP call.
- **Unknown fields.** A writer that changes a record keeps the fields it does not know.
- **Times** are whole seconds in fields that end in `_unix_secs`. Process markers such as
  `wrapper_start_marker` are opaque values, not times.
- **No secret** goes in any file: no key, token, signing secret, message body, or environment value.
- **Missing and unreadable.** A missing file has the meaning that its section gives. An unreadable
  file (bad JSON, no permission) is never read as "missing": the wrapper and the receiver fail
  closed (they start nothing), and the page marks that part unavailable.
- **One owner of the format.** The `paperclip-flow` library has the readers and the shared writers.
  `swarm serve` calls the library and does not parse these files itself.

## Files

| File | Writers | Readers | Track |
|---|---|---|---|
| `config.json` | the owner, by hand | wrapper, page | A |
| `runs/<run_id>.json` | wrapper, watchdog (under `runs/<run_id>.lock`) | wrapper, watchdog, receiver, page | A |
| `runs/<run_id>.json.settled` | wrapper or watchdog, the first to claim the run | receiver, page | A |
| `runs/<run_id>.json.invalid` | watchdog (stage-0 Change 13, no change) | none | A |
| `needs-you.json` (+ `needs-you.lock`) | wrapper, watchdog, receiver, serve | page | shared code |
| `stopped.json` | kill switch (wave 2); tests in wave 1 | wrapper, receiver, page | A, C |
| `stop-claims/<run_id>.json` | kill switch (wave 2); tests in wave 1 | wrapper, watchdog | A |
| `watchdog.json` | watchdog | page | A |
| `receiver.json` | the owner, by hand | receiver | C |
| `receiver.lock` | receiver (one receiver for each state folder) | none | C |
| `events.jsonl` | receiver | receiver, page | C |
| `sources.json` | receiver | page | C |
| `publish.lock` | wrapper | wrapper | stage 0, no change |

### `config.json`

```json
{"project_id": "c0ffee00-…", "repo": "thine/thine-app", "base_branch": "develop",
 "paperclip_web_url": "http://127.0.0.1:3100"}
```

- All four keys are required. A missing or invalid file refuses each start with kind `no_project`.
- `paperclip_web_url` is for display only. Neither the wrapper nor `swarm serve` calls it.
- Later stages add the daily cap (3a) and the tree limit (2).

### Run file

**Admission.** `flow-wrap` always reads `GET /api/heartbeat-runs/<PAPERCLIP_RUN_ID>`, then
`GET /api/issues/<issue id>`, with the run credential. It no longer uses `PAPERCLIP_TASK_ID`. CMD
starts only when both reads work, `config.json` is valid, the issue's `projectId` equals
`project_id`, and `stopped.json` does not exist. The wrapper reads `stopped.json` again right before
it opens the CMD gate. It sets CMD's working folder itself and records that folder.

**Fields.** The stage-0 fields keep their names (`run_id`, `issue_id`, `agent_id`, `api_url`,
`wrapper_pid`, `pgid`, `leader_start_unix_secs`, `start_unix_secs`, `deadline_unix_secs`,
`wrapper_start_marker`, `group_members`). Version 1 adds:

| Field | Type | Meaning |
|---|---|---|
| `issue_key` | string or null | Paperclip identifier, for example `ENG-1482` |
| `issue_title` | string or null | |
| `project_id` | string or null | the issue's project as Paperclip gives it |
| `repo`, `base_branch` | string or null | from `config.json` |
| `base_commit` | null | stage 3a fills it |
| `workspace` | string or null | CMD's real working folder; null when CMD did not start |
| `cmd_started_unix_secs` | number or null | when the CMD gate opened; null when CMD did not start |
| `cost_usd` | null | stage 3a fills it |
| `publish_started_unix_secs` | number or null | set after the publish lock is held, right before publish runs |
| `watchdog_cleanup_cause` | optional string, active file only | records proved cleanup and its cause (`owner stop` if CMD had started and an owner stop claim already existed) so the watchdog can retry the same Needs-you write; the Flow page and other readers ignore it |
| `settled` | object or null | the result; see below |

A run that did not start has null for each process field and for each value it could not read.

**Result.** `settled` is:

| Field | Meaning |
|---|---|
| `outcome` | `done`, `blocked`, `stopped`, or `not_started` |
| `cause` | one plain line, for example `time limit of 1800 s reached` |
| `command_result` | one line about CMD only: `exit 0`, `exit 101`, `killed by SIGKILL`, `not started` |
| `publish_result` | null when no publish ran, else one line such as `exit 0` or `stopped during publish` |
| `exit_code` | number or null |
| `paperclip_status` | the status that Paperclip confirmed (`done` or `blocked`), or null when none was confirmed |
| `at_unix_secs` | |

- `done`: CMD and publish exit 0. `blocked`: non-zero exit, signal, time limit, start failure.
  `stopped`: the run has an owner stop claim (below). `not_started`: refused at admission.
- The wrapper writes Paperclip only for an issue in the configured project. An issue in another
  project, or an issue it could not read, gets no PATCH and no comment.
- A failed Paperclip write does not change `outcome`; it leaves `paperclip_status` null and adds an
  `api_failed` entry. So "CMD exit 0, status write failed" shows both facts.

**One winner.** The wrapper and the watchdog take `runs/<run_id>.lock` before they change a run.
The first to write `settled` wins; the other does not change `settled` and does not make the active
file again. To settle, the winner writes `<run_id>.json.settled`, then removes `<run_id>.json`. When
both files exist after a crash, the `.settled` file is the truth, and the watchdog removes the
active file.

**Cleanup not confirmed.** When the wrapper cannot confirm that the group stopped, it writes its
result into `settled` but keeps the active file (stage-0 Change 7). The watchdog keeps that
`settled`, does its own proved cleanup, and then moves the file. No file is deleted in version 1.

**Owner stop.** The kill switch (wave 2) writes `stop-claims/<run_id>.json`
(`{"at_unix_secs"}`) under the run lock before it signals a proved group. A run that ends with a
claim settles `stopped`, also during publish (`publish_result: "stopped during publish"`). The
global `stopped.json` alone never makes a run `stopped`. A run that the watchdog claimed first stays
a watchdog result. Once the watchdog saves cleanup proof, it retries the same Needs-you entry and
ignores any stop claim that arrived later.

### `needs-you.json`

A JSON array, changed only through the shared library functions, under `needs-you.lock`.

| Field | Type | Meaning |
|---|---|---|
| `id` | string | `<run_id>:<kind>`; one entry for each pair. A repeat of the pair adds no entry. |
| `kind` | string | see below |
| `issue_id`, `run_id` | string | `issue_id` is empty when not known; an empty value matches nothing |
| `issue_key` | string or null | |
| `cause` | string | one plain line |
| `command_result` | string or null | as in the run file |
| `exit_code` | number or null | |
| `at_unix_secs` | number | |
| `handled_unix_secs` | number or null | set by "Mark as handled", cleared by "Undo" (round-3 D5 A) |
| `newer_run_id` | string or null | a later run of the same issue really started (C-10) |

An entry is **open** when `handled_unix_secs` and `newer_run_id` are both null. Else it is in the
"Handled" fold. An entry with `newer_run_id` has no "Undo".

| `kind` | Writer | When |
|---|---|---|
| `failed` | wrapper | the run settled `blocked` (round-3 D1 A) |
| `stopped` | wrapper, watchdog | the run settled `stopped` |
| `not_started` | wrapper | refused because the flow is stopped |
| `no_project` | wrapper | refused because the project or `config.json` is missing or wrong |
| `api_failed` | wrapper | an invalid Paperclip connection setting, a failed Paperclip read at admission, or a failed write at settle |
| `cost_limit` | wrapper, from stage 3a | the cost cap was reached; the page offers no "Start again" (H-14) |
| `processes_may_remain` | wrapper, watchdog | a group stop was not proved or not confirmed |
| `wrapper_gone` | watchdog | the wrapper died or passed its deadline |
| `run_file_unreadable` | watchdog | stage-0 Change 13; `run_id` is the file stem |
| `source_closed` | receiver | the source item of a working run was closed, canceled, or lost its label |

- **Link.** Right after the CMD gate opens, the wrapper sets `newer_run_id` on each entry with the
  same non-empty `issue_id`, another `run_id`, and no link yet. A failure of this write does not stop
  CMD; the wrapper reports it on stderr. An entry added later for an older run gets the link at once
  if a run file shows a later CMD start for the same issue. A newer run never links
  `processes_may_remain` or `run_file_unreadable` entries.
- A writer returns its error to the caller. The receiver does not record a close as done when this
  write failed.

### `stopped.json` and `stop-claims/`

`stopped.json` is `{"at_unix_secs": …}` and exists only while the flow is stopped. The wrapper
refuses a start while it exists (S2); the receiver ignores events while it exists (H-9). "Turn on"
(wave 2) removes it. An unreadable `stopped.json` counts as stopped.

### `watchdog.json`

`{"last_check_unix_secs": …, "tick_secs": 15}`. `run` writes it after each pass with its
`--tick-secs`; `once` writes it with 15. A pass writes it only when it read all run files; a pass
with a read error keeps the old time. An empty or missing `runs/` folder is a complete pass.

### `receiver.json`

Owner-written, no secret. A missing or invalid file starts nothing (deny by default). The page
does not read it.

| Key | Meaning |
|---|---|
| `routine_trigger_id` | Paperclip routine trigger ID |
| `paperclip_api_url` | Paperclip loopback origin |
| `listen` | Linear loopback IP and port; defaults to `127.0.0.1:39010` |
| `linear` | Optional; `organization_id`, `team_id`, `trigger_label_id`, `closed_state_ids`, `canceled_state_ids` |
| `slack` | Optional; `workspace_id`, `channel_ids` |

### `events.jsonl`

One JSON object per line, appended by the receiver only, with one write and an `fsync` for each
line. A reader skips an incomplete last line.

| Field | Type | Meaning |
|---|---|---|
| `at_unix_secs` | number | |
| `source` | string | `linear` or `slack` |
| `delivery_id` | string or null | null when the signature failed |
| `verified` | bool | the signature or the Socket Mode connection proved the sender |
| `filter` | string or null | `pass`, `deny`, or null when not checked |
| `duplicate` | bool | `(source, delivery_id)` was seen before |
| `item_key` | string or null | `linear:<issue id>` or `slack:<workspace>/<channel>/<root ts>`; null when not verified |
| `sender` | string or null | display name; null when not verified or not known |
| `action` | string or null | `created`, `label_added`, `edited`, `closed`, `canceled`, `label_removed`, `reply` |
| `result` | string | see below |
| `routine_run_id` | string or null | the routine run that the event started or was added to |
| `issue_id` | string or null | the Paperclip issue linked to that routine run |
| `error` | string or null | one safe line, no secret |

`result` is one of `run_started`, `added_to_run`, `filtered`, `duplicate`, `ignored_stopped`,
`bad_signature`, `waking`, `wake_failed`, `wake_unknown`.

- Only `created` or `label_added` can start a run. A later event for an `item_key` with a routine
  run gets `added_to_run`, and starts nothing (D-4 A).
- **Wake.** Before it fires the routine trigger, the receiver appends a `waking` line. After the
  answer it appends the final line for the same `delivery_id`. A `waking` line with no final line
  after a restart becomes `wake_unknown`, and the item starts nothing until the owner resolves it.
  The page shows the newest line for each delivery.
- A wrapper run joins an event by `issue_id`. The routine run ID is never a run-file name.
- A failed signature line holds no field taken from the request.

### `sources.json`

```json
{"linear": {"state": "listening", "since_unix_secs": 1796150000,
            "last_event_unix_secs": 1796150300, "last_error": null},
 "slack":  {"state": "not_set_up", "since_unix_secs": 1796150000,
            "last_event_unix_secs": null, "last_error": null}}
```

- `state`: `not_set_up` (a needed setting or credential is missing), `listening` (the local listener
  or the Socket Mode connection is up; not a proof that the tunnel works), `token_refused` (the peer
  refused our own credential), `down` (a known connection or listener failure).
- `since_unix_secs` changes only when `state` changes. `last_event_unix_secs` is the last verified
  event, or null. A missing file means each source is `not_set_up`.
- The receiver opens the listen port only when Linear is set up. If the port cannot open,
  the receiver reports Linear as `down` and exits. When Linear is not set up, Slack runs alone if set up.
- Slack retries client startup failures, connection failures, and refused tokens. It shows
  `token_refused` for a refused token and `down` for a startup or connection failure. Back-off has
  a 5-minute limit; a Slack `Retry-After` can extend it to 15 minutes. Slack retries do not stop
  Linear or the receiver.
- A Slack message passes the sender check only when its `user_team` equals the configured
  workspace. The receiver records a rejection in the event journal if `user_team` is missing.

## Page API in `swarm serve`

The API sends only the fields named here. A new field on disk is not sent until this file names it.

### `GET /api/flow`

The page asks again every 5 s while it is open.

```json
{
  "version": 1,
  "now_unix_secs": 1796150325,
  "day_start_unix_secs": 1796108400,
  "config": {"repo": "thine/thine-app", "base_branch": "develop", "paperclip_web_url": "http://127.0.0.1:3100"},
  "stopped": null,
  "ignored_while_stopped": 0,
  "watchdog": {"last_check_unix_secs": 1796150320, "tick_secs": 15, "state": "ok"},
  "sources": [{"name": "linear", "state": "listening", "since_unix_secs": 1796150000,
               "last_event_unix_secs": 1796150300, "last_error": null}],
  "runs": [],
  "needs": [],
  "events": [],
  "unavailable": []
}
```

- `day_start_unix_secs` is the start of the server's local day, so "today" is the server's day.
- `config` is null when `config.json` is missing: the "not set up" state of F1.
- `stopped` is `{"at_unix_secs"}` or null. `ignored_while_stopped` counts `ignored_stopped` events
  since then.
- `watchdog.state` is `ok`, `stale` (`now - last_check > 3 * tick_secs`), `missing` (no file while
  an active run file exists), or `no_data` (no file and no active run).
- `runs`: each working run, each run settled today, and each older run with an open entry, newest
  first. Fields: `run_id`, `issue_id`, `issue_key`, `issue_title`, `project_id`, `repo`,
  `base_branch`, `base_commit`, `workspace`, `start_unix_secs`, `cmd_started_unix_secs`,
  `deadline_unix_secs`, `cost_usd`, `publish_started_unix_secs`, `settled`, and `state` (`working`,
  or `settled.outcome`), and `paperclip_url`.
- `paperclip_url` is `<paperclip_web_url>/<prefix>/issues/<issue_key>`, with `<prefix>` the part of
  `issue_key` before the last `-`, each segment URL-encoded. It is null when the base is not an
  `http` or `https` URL or `issue_key` is null.
- `needs`: all entries with the fields of the table above, newest first.
- `events`: the newest line of each of the last 20 deliveries, newest first.
- `unavailable` names each part that could not be read, for example `"sources"` or
  `"run:<run_id>"`. That part is null or left out; the other parts still show.

### `POST /api/flow/handled`

Body `{"id": "<entry id>", "handled": true}`; `false` is "Undo". The answer is the new snapshot.

- 404: no entry has this `id`. 409: `false` on an entry with `newer_run_id`.
- 503: `needs-you.lock` was not free in 10 s. 500: the file could not be read or written. Neither
  changes the entry, and the page shows no success.
- A request that changes nothing (already handled) answers 200 and keeps the first time.

## Not in version 1

- **Paperclip reads by `swarm serve`**, so no Paperclip health and no last good read (round-3 D2 A).
  They come with the first stage in which serve reads Paperclip (stage 2, track F).
- **The task tree** (stage 2) and **PR state** (stage 3b).
- **Actions:** "Stop everything", "Turn on flow", and "Stop" or "Keep working" on `source_closed`
  come with the kill switch (wave 2, track E). "Start again" needs its own rule for each kind; a
  killed run is still freed by hand in Paperclip (owner decision on the stage-0 gate).
- **Counts over all runs** and run lookup by ID (stage 4).
- **Trim** of `events.jsonl` and of settled run files.

## Shared example folder

`paperclip-flow/tests/fixtures/state/` holds one example of each JSON file, with: a working run, a
failed run with its open entry, an older run with an open entry, a superseded entry, a refused start
with no CMD, and a source that is down. Track B builds the page on it. The tests of tracks A and C
check their real written files against it.
