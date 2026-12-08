# Flow state: receiver files, secrets, routine, events, sources

Part of the Flow state contract. [`../STATE.md`](../STATE.md) owns the rules for all files and the file table.

## `receiver.json`

Written by the owner by hand, or by the setup panel of serve under `config.lock` (it sets only
the keys of its row and keeps the rest); no secret. A missing or invalid file starts nothing (deny
by default). The page does not read it; the setup panel reads it back.

| Key | Meaning |
|---|---|
| `routine_trigger_id` | the trigger's `publicId`, the ID in the fire URL `/api/routine-triggers/public/<publicId>/fire`; not the trigger's `id`, which gives 404 |
| `routine_id` | optional; the routine's own ID, required to offer Resolve |
| `paperclip_api_url` | Paperclip loopback origin |
| `listen` | Linear loopback IP and port; defaults to `127.0.0.1:39010` |
| `linear` | Optional; `organization_id`, `team_id`, `trigger_label_id`, `closed_state_ids`, `canceled_state_ids`, and optional `public_host`, the Linear host name of the tunnel, which only the setup panel's edge check reads |
| `slack` | Optional; `workspace_id`, `channel_ids`. For `slack` and `linear`, `null` means no source, like a missing key |

**Secrets** are in the macOS login Keychain as generic passwords, never in a file, an argument or a
launchd plist. The setup panel stores the Slack app token, the Linear signing secret and the
trigger bearer with `security -i` (the value on stdin) and then restarts flow-receiver with
`launchctl kickstart -k`, because the receiver reads them only at start (Decision 4 A). The receiver reads them at start with `security find-generic-password -s <service> -w`.

| Service | Used by |
|---|---|
| `swarm-flow-linear-secret` | receiver: the Linear webhook signing secret |
| `swarm-flow-slack-app-token` | receiver: the Slack app-level token for Socket Mode |
| `swarm-flow-trigger-bearer` | receiver: the bearer of the routine trigger, for both sources |
| `swarm-flow-board-key` | optional; kill switch only, in a Paperclip mode with sign-in; `flow-watchdog paperclip-auth` writes it ([`proxy.md`](proxy.md)) |
| `swarm-flow-admin-login` | optional; `flow-watchdog paperclip-auth` only, the login of the account that owns the board key ([`proxy.md`](proxy.md)) |
| `swarm-flow-read-key` | optional; `swarm serve` Paperclip reads, in a mode with sign-in; `flow-watchdog paperclip-auth` writes it ([`proxy.md`](proxy.md)) |
| `swarm-flow-read-login` | optional; `flow-watchdog paperclip-auth` only, the login of the account that owns the read key ([`proxy.md`](proxy.md)) |

- Not found means not set. Any other read error makes the source that needs the item `not_set_up`
  with `last_error: "credential unreadable"`; the receiver keeps running. The trigger bearer is
  needed by both sources, so without it both are `not_set_up`.
- The Keychain does not keep these items from other processes of the same user. This is accepted
  for stage 1 and is an open risk before stage 3a runs a real CLI.

**Routine.** The Paperclip routine that the trigger fires uses `concurrencyPolicy: always_enqueue`,
so that each source item gives its own routine run (the default `coalesce_if_active` would merge a
second wake, which the receiver records as `wake_unknown`). Its trigger uses `signingMode: bearer`,
and the routine sets the Flow project on the issue that it makes.

## `events.jsonl`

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
| `wake_routine_trigger_id` | optional string | the public trigger ID used for this reservation; only on `waking` |
| `wake_paperclip_api_url` | optional string | the credential-free loopback origin used for this reservation; only on `waking` |

`result` is one of `run_started`, `added_to_run`, `filtered`, `duplicate`, `ignored_stopped`,
`bad_signature`, `waking`, `wake_failed`, `wake_unknown`.

- Only `created` or `label_added` can start a run. A later event for an `item_key` with a routine
  run gets `added_to_run`, and starts nothing (D-4 A).
- **Wake.** Before it fires the routine trigger, the receiver appends a `waking` line. After the
  answer it appends the final line for the same `delivery_id`. A `waking` line with no final line
  after a restart becomes `wake_unknown`, and the item starts nothing until the owner resolves it.
  The page shows the newest line for each delivery.
- Only a refused connection to the loopback trigger (`ConnectionRefused`) gives `wake_failed`,
  because nothing was sent. Any other send error gives `wake_unknown`.
- **Resolve.** The owner resolves a `wake_unknown` through a request file
  `wake-resolutions/<source>-<delivery_id>.json`, written by the library for serve or for
  `flow-watchdog resolve`:
  `{"source", "delivery_id", "choice": "no_run" | "run_started", "routine_run_id", "issue_id", "at_unix_secs"}`.
  The receiver reads the folder at each event and on a 5 s tick (a check time, not a promise that
  the request is done by then). It applies a request only for the current reservation of that
  delivery and only if the `wake_unknown` entry still exists. It removes a stale request with no
  other change. An invalid request file goes to `wake-resolutions/rejected/`; the receiver logs
  one line and continues with the other requests and events. If the move fails, the receiver logs
  the failure once, skips that file until the next tick, and continues intake. To apply a valid
  request, it appends the final line,
  then marks the `wake_unknown` entry handled, then removes the request. For a batch, the receiver
  appends the final lines before taking the Needs-you lock for one update, then removes the
  requests. A retry after a crash finds any saved final lines and finishes the missing steps.
  - `no_run`: the line is `wake_failed` with error `resolved by owner: no run started`, and the
    item can start again. Offered only when Paperclip shows no routine run for the item.
  - `run_started`: the line is `run_started` with the routine run and issue that Paperclip shows
    for the item; both IDs are required. Offered only when Paperclip shows a matching routine run
    and issue, and only after a scratch probe proves that lookup (track E).
  - In each other case the item stays parked. A wrong `no_run` lets a later `created` or
    `label_added` event start a second run, and the Resolve text says so.

  For either choice, the saved origin and trigger must match the current receiver settings, and
  Paperclip must list that trigger's `publicId` on the configured routine. In
  `GET /api/routines/<routine_id>/runs?limit=200`, `run_started` needs exactly one match by
  `triggerPayload.source`, `triggerPayload.item_key` and `idempotencyKey` (the delivery ID), with
  a created issue and both IDs. `no_run` needs fewer than 200 rows and no match for the source
  and item. Old reservations without the saved origin and trigger, a full list without an exact
  match, and an unreadable answer leave the item parked. In sign-in mode the lookup uses the
  optional `swarm-flow-read-key`, not the board key. An unreadable Keychain item is reported
  separately from a missing key or invalid receiver settings.
- A wrapper run joins an event by `issue_id`. The routine run ID is never a run-file name.
- A failed signature line holds no field taken from the request.

## `sources.json`

```json
{"linear": {"state": "listening", "since_unix_secs": 1796150000,
            "last_event_unix_secs": 1796150300, "last_error": null},
 "slack":  {"state": "not_set_up", "since_unix_secs": 1796150000,
            "last_event_unix_secs": null, "last_error": null}}
```

- `state`: `not_set_up` (a needed setting or credential is missing or unreadable), `listening` (the local listener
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
