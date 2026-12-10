# Flow state: the page API in `swarm serve`

Part of the Flow state contract. [`../STATE.md`](../STATE.md) owns the rules for all files and the file table.

## `GET /api/flow`

The page asks again every 5 s while it is open.

```json
{
  "version": 1,
  "now_unix_secs": 1796150325,
  "day_start_unix_secs": 1796108400,
  "config": {"repo": "thine/thine-app", "base_branch": "develop", "paperclip_web_url": "http://127.0.0.1:3100",
             "tree_task_limit": 12},
  "stopped": null,
  "paperclip": {"state": "ok", "last_good_read_unix_secs": 1796150322, "last_error": null},
  "trees": [],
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
- `stopped` is `{"at_unix_secs", "paperclip_paused"}` or null. `ignored_while_stopped` counts
  `ignored_stopped` events since then.
- `paperclip.state` is `ok`, `down`, `refused` (401 or 403), `no_data` (no good read since
  serve started), `not_set_up` (no `paperclip_api_url`), or `misconfigured` (setup cannot be used).
  Invalid config, a non-loopback URL, a missing read key, or a 2xx health reply without valid
  Paperclip JSON or a known mode gives `misconfigured` with a reason in `last_error`. A non-2xx
  health reply other than 401 or 403, a non-HTTP reply, a refused connection, or a closed
  connection gives `down`. The state is also `down` when the shared deadline expires before
  the health request, a tree read, or the Keychain read completes. Other Keychain read errors
  give `misconfigured`. The last good read time is null before the first good read.
  A failure keeps old trees with their own read times. When the shared deadline expires,
  completed trees are fresh and the remaining cached trees are stale.
- **Paperclip reads.** serve reads Paperclip only through the library's reader, only at the loopback
  `paperclip_api_url`. In `local_trusted` mode it uses no key; in a mode with sign-in it uses the
  optional read key (`swarm-flow-read-key`), or shows `misconfigured` if the key is missing. It never uses the board key for a
  read. serve keeps one in-memory cache: a `GET` refreshes it when it is older than 5 s, with one 2 s
  deadline for the whole read, for the newest 20 parents. Refreshes at the same time join into one,
  and a `POST` does not refresh.
- `trees`: one entry for each parent issue of a shown run that started CMD, newest first:
  `parent_issue_id`,
  `issue_key`, `title`, `paperclip_url`, `lead_run_id`, `lead_result`, `children`, and
  `read_unix_secs`, `stale`, and `truncated`. The reader walks child pages until an empty reply
  or until it sees a child past the 200-child cap. In that case it sets `truncated` and shows
  only the first 200. `lead_result` is `{"kind", "tasks", "limit", "reason"}`, with `kind` one of
  `working`, `made`, `incomplete`, `no_task`, `limit_reached`. Each child is `issue_id`,
  `issue_key`, `title`, `status`, `blocked_by`, `run_id`, and `paperclip_url`. A `blocked_by`
  row has `issue_id`, `issue_key`, and `status` from Paperclip, even for a blocker outside
  the tree. Only a blocker with status `done` counts as resolved.
- The lead can write one short plain-text reason in the Markdown body of the issue document
  `flow-lead-result` (`PUT /api/issues/<lead id>/documents/flow-lead-result`). The reader uses
  `GET` on that document for `lead_result.reason`; no document gives null. It never reads the
  last comment for the reason, because the wrapper's exit-0 comment is always last.
- `watchdog.state` is `ok`, `stale` (`now - last_check > 3 * tick_secs`), `missing` (no file while
  an active run file exists), or `no_data` (no file and no active run).
- `runs`: each working run, each run settled today, and each older run with an open entry, newest
  first. Fields: `run_id`, `issue_id`, `issue_key`, `issue_title`, `project_id`, `repo`,
  `base_branch`, `base_commit`, `workspace`, `start_unix_secs`, `cmd_started_unix_secs`,
  `deadline_unix_secs`, `cost_usd`, `publish_started_unix_secs`, `settled`, and `state` (`working`,
  or `settled.outcome`), `parent_issue_id`, and `paperclip_url`.
- `paperclip_url` is `<paperclip_web_url>/<prefix>/issues/<issue_key>`, with `<prefix>` the part of
  `issue_key` before the last `-`, each segment URL-encoded. It is null when the base is not an
  `http` or `https` URL or `issue_key` is null.
- `needs`: all entries with the fields of the `needs-you.json` table in [`runs.md`](runs.md), newest first. A `wake_unknown` entry
  also has `resolving: true` while its request file exists. An open `source_closed` entry has
  `stop_claimed: true` once the stop has a claim; the page no longer offers "Keep working".
  With a settled file for that run, the entry also has `stop_settled: true`, and the page offers
  "Mark as handled".
- A held-push entry (`needs::HELD_PUSH`: `ci_change`, `no_remote`, `needs_fork`) has
  `held_push: true`, and an entry that Start again may answer (`needs::RESTARTABLE`: `stopped`,
  `wrapper_gone`, `failed`, `no_account`) has `restartable: true`; the page offers its buttons from these
  flags, so the kinds have one list. An open held-push entry has `push: {"state",
  "at_unix_secs", "error"}` while its answer file exists ([`push.md`](push.md), Push answer).
  An `ask_first` entry has `deadline_unix_secs`, when flow-watchdog declines it (null without a
  readable `config.json` or a valid `ask_first_deadline_secs`). A restarted entry has
  `restarted_issue_key` (and `restarted_issue_id`).
- `events`: the newest line of each of the last 20 deliveries, newest first.
- `unavailable` names each part that could not be read, for example `"sources"`,
  `"run:<run_id>"`, `"paperclip"` or `"tree:<issue_id>"`. That part is null or left out; the other
  parts still show.

## `POST /api/flow/handled`

Body `{"id": "<entry id>", "handled": true}`; `false` is "Undo". The answer is the new snapshot.

- 404: no entry has this `id`. 409 with `code: "superseded"`: Undo on an entry with
  `newer_run_id`. 409 with `code: "wake_unknown"`: any request on an unknown wake. Only Resolve closes it.
- "Keep working" on a `source_closed` entry is this call with `true`. It returns 409 once a stop
  claim exists and the run has not settled (`code: "stop_claimed"`). After settlement,
  "Mark as handled" uses the same call with `true`.
- 503: `needs-you.lock` was not free in 10 s. 500: the file could not be read or written. Neither
  changes the entry, and the page shows no success.
- A request that changes nothing (already handled) answers 200 and keeps the first time.

## Kill switch and Resolve routes (track E)

Each route runs the library function of the same name and answers with the new snapshot. Like
the other mutating routes, they pass the serve guard first. 503: a lock was not free in 10 s.
The server reads the clock before making changes. 500: a clock or state operation failed.
A Stop 500 or 503 may leave the stop flag set. Repeat Stop to complete the missing work.

- `POST /api/flow/stop`, body `{}`: Stop as in [`runs.md`](runs.md), `stopped.json`. The answer adds `report`
  (`groups_stopped`, `not_proved` run IDs, `pause`). Invalid configuration returns 500 with
  `code: "invalid_flow_configuration"`. If the page has no reply in 60 seconds, it reports
  that it could not confirm the action and reads the snapshot again. It also reads the snapshot
  after a Stop 503, since part of Stop may have finished.
- `POST /api/flow/turn-on`, body `{}`: Turn on. If a pause is possible but either company setting
  is absent, the successful answer includes `report.notice: "Paperclip resume skipped: no company configured"`.
  502: the Paperclip resume failed, and the flag stays. A call while the flow is not stopped
  answers 200 and changes nothing.
- `POST /api/flow/stop-run`, body `{"run_id"}`: "Stop" on a `source_closed` entry. 404: no such
  working run. 409 includes a `code`: `no_open_source_closure` means there is no open
  `source_closed` entry, and `stop_not_proved` means the group stop was not verified.
- `GET /api/flow/resolve?id=<entry id>`: guarded, read-only lookup for the dialog. It returns
  `{"choice":"no_run"}`, `{"choice":"run_started","routine_run_id","issue_id"}`, or
  `{"choice":"none","reason"}` if neither is offered. 404: no open `wake_unknown` entry has this ID.
- `POST /api/flow/resolve`, body `{"id": "<entry id>", "choice": "no_run" | "run_started"}`: writes
  the request file after checking the offer again. 404: no open `wake_unknown` entry has this `id`. 409: the choice is not offered
  now (see Resolve in [`receiver.md`](receiver.md)), or the request is stale.

## Setup, push, ask-first and Start again routes (Phase 3)

Each write route passes the serve guard, runs its library function, and answers with the new
snapshot; `report` holds the extra answer. Codes: 404 no matching open entry; 409 with `code`
`push_running`, `ask_not_pending`, `not_blocked_yet` or `run_live`, or a 409 with no code for a
done step; 502 a Paperclip write failed (the message names the step); 503 with `Retry-After` a
lock was not free in 10 s, or another setup action runs; 500 a program on this Mac failed (the
Flow binaries are not installed, `expose` or Keychain failed); 400 an invalid field (the message
names it). A setup body holds secrets, so serve's error log keeps no request body of this route.

- `GET /api/flow/setup`: `{"rows": [Row]}`, with one 5 s deadline for all Paperclip reads. A
  `Row` is `{"id", "state", "detail", "since_unix_secs", "action"}`: `state` is `ok`,
  `needs_action`, `waiting` (an outside step that only time or the owner finishes), `down` or
  `unavailable`; `detail` is one line of read-back with no secret; `action` is `{"step",
  "label"}` or null. The rows, in order: `paperclip`, `company`, `routine`, `proxy`, `limits`,
  `jobs`, `keys`, `agent_user`, `box`, `accounts`, `slack`, `linear`, `edge`. `accounts` reads,
  for the routine's `--agent` or `--profile` target (parsed with `flow-wrap`'s own grammar;
  a `--profile` is resolved once via static `swarm roles --json` to all flow-wrap-supported
  runners with no network usage refresh; `pi` runners outside `claude-bridge/*` keep their own
  login and are not checked here), serve's own `swarm accounts --provider <agent> --json`
  for each referenced `claude` or `codex` provider, the account reads together
  and all swarm reads within half of the time left, and shows names only: how many accounts are
  signed in, and the account that swarm's pick (`auto`) names first (`swarm picks <auto> first`; a
  run passes over it when its login cannot be used); swarm owns that rule. It is
  `ok` when every referenced `claude` or `codex` provider has an account (or when the routine runs
  neither), `needs_action` with the command
  `swarm accounts login --provider <agent> --name NAME --revision <revision> --json` when any
  referenced provider has none (or when a `--profile` is missing or has no runner supported by
  flow-wrap), `unavailable` when `swarm roles --json` is unreadable/malformed or any account list
  cannot be read, and `waiting` until the routine row reads the agent.
  The steps `jobs` and `agent_user` have no POST: the page shows
  `paperclip-flow/scripts/launchd.sh install` and `sudo paperclip-flow/scripts/agent-user.sh
  install`, to run once in Terminal.app from the checkout, because sudo needs a password that the
  page cannot take. `agent_user` runs `<swarm root>/flow-bin/bin/flow-wrap --state-dir <root>/flow
  --check-agent-user` at each read, with no sudo from serve ([`agent-user.md`](agent-user.md)):
  `ok`, `needs_action` "Not set up" for the cause "agent user is not set up", `down` with any other
  cause, or `waiting` until the binaries are installed. `box` shows the last `box` step of this
  serve: `waiting` until both addresses are saved and `agent_user` is `ok`, then `needs_action`
  "Not checked since swarm serve started", `ok`, or `down` with each failed check.
- `POST /api/flow/setup`: `{"step", …fields}`, one object tagged by `step`, with no unknown
  field. Steps and fields: `paperclip` (`api_url`, `web_url`), `company` (`name`, `clone`,
  `base_branch`), `routine`, `proxy` (`agent_api_url`), `limits` (`tree_task_limit`,
  `ask_first_deadline_secs`, each a number; a missing one keeps the saved value), `keys`, `box`,
  `slack` (`workspace_id`, `channel_ids`, `app_token`), `linear` (`organization_id`,
  `team_id`, `trigger_label_id`, `closed_state_ids`, `canceled_state_ids`, `public_host`,
  `signing_secret`), `edge`, `tunnel` (`setup::POST_STEPS`). `report.notice` is the next step
  when there is one (for `keys`, the printed next step); the page reads the rows again with GET.
  A secret field goes to Keychain only, after the other fields pass, and is read back; an empty
  one keeps the stored item. One action runs at a time (`setup.lock`), so two requests cannot
  make two companies or routines. The config writer takes `config.lock` (10 s), sets only the
  named keys, and writes nothing when the result is invalid. Its field rules are the readers'
  own: `paperclip_api_url` a loopback `http` origin with an explicit port and `agent_api_url`
  an `http://IP:PORT` on loopback (flow-proxy's rules), the two on different addresses;
  `base_branch` a name that `git check-ref-format` takes as `refs/heads/<name>`. The `company`
  step checks its fields before its first Paperclip write. The rows read Paperclip with the read key (no key in
  `local_trusted`); the actions write with the board key. `slack`, `linear` and `routine`
  restart flow-receiver. `edge` runs three probes of `https://<public_host>` with no secret:
  `GET /linear` and `POST /api/health` must get 403 or 404 at the edge, and `POST /linear` with
  `Linear-Signature: invalid` the receiver's 401; the result stays in serve's memory. `tunnel`
  runs `$HOME/.local/bin/expose flow-linear` (Decision 8 A). `box` runs `flow-wrap --state-dir
  <root>/flow --probe` (35 s), which starts the agent profile as a run start does, as the agent
  user, in a scratch run folder, with three checks: `paperclip` (curl to Paperclip's port must not
  connect, and counts only when the owner side reached it just before; else it fails with "not
  proved: Paperclip does not answer"), `proxy` (`agent_api_url` `/api/agents/me` must answer 401)
  and `owner-file` (a file in the scratch folder that the agent user may read by an ACL entry
  must not read in the box). It prints one line `{"ok", "checks": [{"name", "ok",
  "seen"}]}` and exits 0 only when all pass; a box that does not start is one failed check
  `start`. The result stays in serve's memory.
- `POST /api/flow/push`, body `{"run_id", "approve": bool}`: the run must have an open held-push
  entry and no running answer (409 `push_running`). serve claims the answer file and starts
  `<swarm root>/flow-bin/bin/flow-watchdog --state-dir <root>/flow approve-push|refuse-push
  RUN_ID` in its own process group with null stdio, and does not wait for the answer. When
  flow-watchdog ends before it takes the claim over, serve marks the answer `failed`. A missing
  binary answers 500 "Flow binaries are not installed". The push gets serve's environment, so an
  ssh remote needs `SSH_AUTH_SOCK` in it.
- `POST /api/flow/ask`, body `{"id", "approve": bool}`: `ask::answer` on the `ask_first` entry
  `id`; 409 `ask_not_pending` when Paperclip no longer holds the request.
- `POST /api/flow/start-again`, body `{"run_id"}`: Start again ([`owner-actions.md`](owner-actions.md)).
  `report.new_issue_key` is the new issue; `report.notice` says when the comment on the old
  issue failed. 409 `not_blocked_yet`: Paperclip has not blocked the old issue yet; 409
  `run_live`: a run of it is live.
