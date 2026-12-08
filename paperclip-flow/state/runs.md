# Flow state: runs, Needs you, stop flag, watchdog

Part of the Flow state contract. [`../STATE.md`](../STATE.md) owns the rules for all files and the file table.

## `config.json`

```json
{"project_id": "c0ffee00-…", "repo": "thine/thine-app", "base_branch": "develop",
 "paperclip_web_url": "http://127.0.0.1:3100", "tree_task_limit": 12,
 "agent_api_url": "http://127.0.0.1:39020",
 "paperclip_api_url": "http://127.0.0.1:3100", "company_id": "f10e0000-…"}
```

- Required: `project_id`, `repo`, `base_branch`, `paperclip_web_url`, and `tree_task_limit` (a
  whole number from 1 to 100). A missing or invalid file or key refuses each start
  with kind `no_project`, and the cause names the key, for example `tree_task_limit`. The example
  folder and the live setup both hold `tree_task_limit`, so no start needs a second rule for it.
- `agent_api_url` is the address of `flow-proxy`, an `http` loopback origin only. It is the one
  Paperclip address that an agent can reach: flow-wrap passes it to the agent as
  `PAPERCLIP_API_URL`, and the agent profile allows only its port. flow-wrap itself and the
  kill switch keep calling Paperclip directly. `flow-proxy` reads it through `Config::read` and
  does not start without it ([`proxy.md`](proxy.md)). Of the run steps, only flow-wrap requires
  it: a start with no `agent_api_url`, or with one that does not answer
  an HTTP request within 2 s, settles `not_started` with kind `no_boundary` (build-plan Decision
  4). Stop, the page and the other readers work without it.
- `publish_loopback_port` (optional, a port number) is the one loopback port that the push may
  reach, for a push to a git server on this Mac; with none, the push reaches no loopback address.
  A value that is not a port reads as absent.
- Optional: `paperclip_api_url` (an `http` loopback origin only) and `company_id` (the Paperclip
  company that only Flow uses). The kill switch needs both for the pause; `swarm serve` needs
  `paperclip_api_url` for its Paperclip read. `flow-proxy` does not start without
  `paperclip_api_url`, and `flow-watchdog paperclip-auth` stops without it ([`proxy.md`](proxy.md)). Without them, Stop still writes the flag and ends the
  groups, and the page shows that no pause call was sent and that Paperclip is `not_set_up`.
  A present field with a non-string value is invalid configuration. Stop reports the error and
  leaves the flow stopped.
- `ask_first_deadline_secs` (optional, a whole number from 60 to 86400, default 1800) is how
  long an ask-first request may wait for the owner; flow-watchdog then declines it (Decision 6 A).
  Only the ask-first sweep reads it: another value fails the sweep with an error that names the
  key, and every other reader works. The setup panel's Limits row writes it and
  `tree_task_limit`.
- **Setup in progress.** A file that is a JSON object with no `project_id` key is setup in
  progress: the setup panel writes it one row at a time, and its company step adds `project_id`.
  Every reader that needs the project treats it as a missing file (Flow is not set up), so the
  page shows the setup panel and a start settles `not_started` with kind `no_project`. Stop's
  pause needs only `paperclip_api_url` and `company_id` (`Config::read_company`), so it pauses a
  company that such a file names.
- `paperclip_web_url` is for display only. No component calls it. `paperclip_api_url` is the one
  that serve, the kill switch, `flow-proxy` and `paperclip-auth` call.
- A later stage adds the daily cap (3a).

## Run file

**Admission.** `flow-wrap` always reads `GET /api/heartbeat-runs/<PAPERCLIP_RUN_ID>`, then
`GET /api/issues/<issue id>`, with the run credential. It no longer uses `PAPERCLIP_TASK_ID`. CMD
starts only when both reads work, `config.json` is valid, the issue's `projectId` equals
`project_id`, and `stopped.json` does not exist. The wrapper reads `stopped.json` again right before
it opens the CMD gate. It sets CMD's working folder itself and records that folder.

**Tree limit (stage 2).** For an issue with a parent, CMD also starts only when the parent has no
parent (one level of children) and the child is in the first `tree_task_limit` direct children
listed by Paperclip in creation order. A distinct child ID holds a slot once its CMD starts, even
if the issue is later hidden or deleted. A refusal that did not start CMD holds no slot. The rest
of the capacity goes to unstarted children in creation order up to the candidate. A started child
in the first `tree_task_limit` can restart without a new slot. The wrapper uses
`runs/<parent_issue_id>.tree.lock` to check local history and record the start without another child
taking the same slot. It holds no lock across an HTTP call.

The wrapper checks the tree after the project check and the duplicate-run check. If the child does
not qualify, the run settles `not_started` with kind `tree_limit`; the wrapper blocks the issue in
Paperclip and adds a comment. A failed tree read from Paperclip instead settles `not_started` with
kind `api_failed` and does not write to Paperclip. If the wrapper cannot check the local history
or take the tree lock, it likewise starts nothing and writes no Paperclip status; the local entry
has kind `failed`. If the wrapper cannot take the run lock again after the tree reads, it reports
`run file unavailable` the same way as for the first lock. This guard is the spend guard of stage
2: a refused child starts no command.

**Agent boundary (build-plan Phase 1).** After the tree check, CMD starts only inside the
agent profile. [`boundary.md`](boundary.md) owns the profile, the run folder, the environment,
the work folder, the logins and the `no_boundary` and `no_account` refusals.

**Fields.** The stage-0 fields keep their names (`run_id`, `issue_id`, `agent_id`, `api_url`,
`wrapper_pid`, `pgid`, `leader_start_unix_secs`, `start_unix_secs`, `deadline_unix_secs`,
`wrapper_start_marker`, `group_members`). `pgid`, `leader_start_unix_secs` and `group_members`
name the group of the step that runs now: CMD's, then the bundle step's, then the push's; each
step records its group before it runs. Version 1 adds:

| Field | Type | Meaning |
|---|---|---|
| `issue_key` | string or null | Paperclip identifier, for example `ENG-1482` |
| `issue_title` | string or null | |
| `parent_issue_id` | string or null | the issue's `parentId` as Paperclip gives it at admission; null for a lead run (stage 2) |
| `project_id` | string or null | the issue's project as Paperclip gives it |
| `repo`, `base_branch` | string or null | from `config.json` |
| `base_commit` | null | stage 3a fills it |
| `workspace` | string or null | Paperclip's work folder, the trusted clone that CMD's copy came from; null when CMD did not start |
| `cmd_started_unix_secs` | number or null | when the CMD gate opened; null when CMD did not start |
| `cost_usd` | null | stage 3a fills it |
| `publish_started_unix_secs` | number or null | set after the publish lock is held, when the push starts |
| `watchdog_cleanup_cause` | optional string, active file only | records proved cleanup and its cause (`owner stop` if CMD had started and an owner stop claim already existed) so the watchdog can retry the same Needs-you write; the Flow page and other readers ignore it |
| `settled` | object or null | the result; see below |

A run that did not start has null for each process field and for each value it could not read.

**Result.** `settled` is:

| Field | Meaning |
|---|---|
| `outcome` | `done`, `blocked`, `stopped`, or `not_started` |
| `cause` | one plain line, for example `time limit of 1800 s reached` |
| `command_result` | one line about CMD only: `exit 0`, `exit 101`, `killed by SIGKILL`, `not started` |
| `publish_result` | null when no push ran, else one line such as `exit 0`, `stopped during publish`, or `nothing to publish: ...` when the agent changed nothing |
| `exit_code` | number or null |
| `push_access` | whether the push's GitHub login may push to `origin`, as the run's one access check found it; null when no check ran. An approval of a held push uses it ([`push.md`](push.md)) |
| `paperclip_status` | the status that Paperclip confirmed (`done` or `blocked`), or null when none was confirmed |
| `at_unix_secs` | |

- `done`: CMD exits 0, and the push exits 0 or the agent changed nothing. `blocked`: non-zero exit, signal, time limit, start failure.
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

**Owner stop.** The kill switch writes `stop-claims/<run_id>.json`
(`{"at_unix_secs"}`) under the run lock before it signals a proved group. It first stops the
run's box as the agent user (`flow-wrap --as-agent sweep`, [`agent-user.md`](agent-user.md)), because
the owner cannot signal those processes; a group that is then empty counts as stopped. It writes a claim only
for a run with `cmd_started_unix_secs`, as the watchdog uses a claim only then. Claims are never
removed; a new run has a new `run_id`, so an old claim matches nothing. "Stop" on a
`source_closed` entry does the same for that one run only: no flag and no pause. It marks that
entry handled only after a verified stop and allows Undo. Keep working is not available once a
claim exists, including after an unproved stop. Once the run has a settled file, the owner can
mark an open source closure as handled. The claim is saved under the Needs-you lock
to serialize with Keep working. The stop releases that lock before signaling, then takes it
again to answer the entry. A run that ends with a
claim settles `stopped`, also during publish (`publish_result: "stopped during publish"`). The
global `stopped.json` alone never makes a run `stopped`. A run that the watchdog claimed first stays
a watchdog result. Once the watchdog saves cleanup proof, it retries the same Needs-you entry and
ignores any stop claim that arrived later.

## `needs-you.json`

A JSON array, changed only through the shared library functions, under `needs-you.lock`.

| Field | Type | Meaning |
|---|---|---|
| `id` | string | `<run_id>:<kind>`; one entry for each pair. A repeat of the pair adds no entry. For `wake_unknown`, `run_id` is `<source>:<delivery_id>`, because a wake has no run. |
| `kind` | string | see below |
| `issue_id`, `run_id` | string | `issue_id` is empty when not known; an empty value matches nothing |
| `issue_key` | string or null | |
| `cause` | string | one plain line |
| `command_result` | string or null | as in the run file |
| `exit_code` | number or null | |
| `at_unix_secs` | number | |
| `handled_unix_secs` | number or null | set by "Mark as handled", cleared by "Undo" (round-3 D5 A) |
| `newer_run_id` | string or null | a later run of the same issue really started (C-10) |
| `restarted_issue_id`, `restarted_issue_key` | optional string | "Start again" made this new issue; the entry is handled ([`owner-actions.md`](owner-actions.md)) |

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
| `run_folder_kept` | watchdog | sudo or the agent side did not take the sweep or removal of a run folder 20 ticks in a row; the folder and its box marker stay and are tried once an hour; the cause names sudo or the agent side's exit, and `agent-user.sh check`; `issue_id` is empty ([`agent-user.md`](agent-user.md)) |
| `source_closed` | receiver | the source item of a working run was closed, canceled, or lost its label |
| `tree_limit` | wrapper, from stage 2 | a child past `tree_task_limit`, or a child of a child, was refused |
| `no_boundary` | wrapper | a part of the agent boundary is missing or unsafe; see Agent boundary |
| `no_account` | wrapper | no claude or codex account, or no codex or pi login, could be used at the start; or, during the run, every account is spent or unusable, the account pick fails, or codex refuses to resume its thread on another ChatGPT account; a run that parks this way settles `blocked`, and its cause names the reason, for spent accounts each tried account and the first reset; Start again offers a fresh start of the task; see Agent boundary and [`account-switch.md`](account-switch.md) |
| `ci_change` | wrapper | the run's commits change a CI file, so nothing was pushed; the cause names the files; `flow-watchdog approve-push` or `refuse-push` answers it (owner decision m15) |
| `no_remote` | wrapper | the work folder has no remote `origin`; the work waits in `refs/flow/<run_id>`; answered the same way |
| `needs_fork` | wrapper | the push's GitHub login may not push to `origin`, or its check failed; nothing was pushed; an approval pushes to the owner's fork (owner decision m16) |
| `ask_first` | watchdog | a Paperclip tool call waits for the owner's approval; `run_id` is `ask:<request id>`, `issue_id` the request's issue, and the cause `asks to run <tool name>`, never its arguments ([`owner-actions.md`](owner-actions.md), Ask-first requests) |
| `wake_unknown` | receiver | the outcome of a routine wake is not known; `issue_id` is empty; only Resolve closes it ([`receiver.md`](receiver.md), Resolve) |

- **`wake_unknown` has no "Mark as handled".** Handling it would hide the row while the item stays
  parked. The receiver sets `handled_unix_secs` only after it has written the Resolve line to
  `events.jsonl`.

- **Link.** Right after the CMD gate opens, the wrapper sets `newer_run_id` on each entry with the
  same non-empty `issue_id`, another `run_id`, and no link yet. A failure of this write does not stop
  CMD; the wrapper reports it on stderr. An entry added later for an older run gets the link at once
  if a run file shows a later CMD start for the same issue. A newer run never links
  `processes_may_remain`, `run_file_unreadable`, `run_folder_kept`, `ci_change`, `no_remote`,
  `needs_fork` or `ask_first` entries: a held push or a tool request waits for the owner whatever
  runs later.
- A writer returns its error to the caller. The receiver does not record a close as done when this
  write failed.

## `stopped.json` and `stop-claims/`

`stopped.json` is `{"at_unix_secs": …, "paperclip_paused": true}` and exists only while the flow
is stopped. The wrapper refuses a start while it exists (S2); the receiver ignores events while it
exists (H-9). An unreadable `stopped.json` counts as stopped.

**Stop** is one call, under `kill-switch.lock` (10 s wait), in this order:

1. Write `stopped.json` if it is missing, with `paperclip_paused: false`. A legacy flag that
   lacks `paperclip_paused` means `true`. If the flag cannot be read, Stop rewrites it with
   `paperclip_paused: true`; the flow remains stopped.
2. For each active run with a CMD start, concurrently: write its stop claim under the run lock, then stop its
   group with the watchdog's identity check. A group that is not proved is reported "not proved";
   nothing else is killed.
3. Wait until each claimed run settles. The wait is at most 15 s for each group, not a total.
4. When `paperclip_api_url` and `company_id` are set: write `paperclip_paused: true` first, then
   pause the company (`PATCH /api/companies/<company_id> {"status": "paused"}`). A pause that
   timed out or failed keeps `true`, because a lost answer does not prove that no pause applied.
   `false` means only that no pause call was sent. The pause is on the company, never on the
   routine: a paused routine refuses each wake with 409.

Stop answers with a report: the groups stopped, the runs not proved, and the pause as `paused`,
`sent_unconfirmed`, `not_sent`, or `failed`. Any part that is not complete leaves the flag, and a
second Stop repeats only the missing parts.

**Turn on** takes the same lock. A configured company needs a confirmed resume
(`{"status": "active"}`) before Turn on removes a paused flag. An unreadable `stopped.json` counts
as paused. If the resume fails, the flag stays and Turn on fails. If either `paperclip_api_url` or
`company_id` is absent, Turn on removes the paused flag without a resume call and reports
"Paperclip resume skipped: no company configured". Turn on does not start or replay any run.

**Credentials for Paperclip writes.** In Paperclip's `local_trusted` mode, the pause and the resume
use no key. In a mode with sign-in, the kill switch reads the board key from the Keychain item
`swarm-flow-board-key` at the call and keeps it only for that call. A missing key in that mode
reports the pause as `not_sent`.

## `watchdog.json`

`{"last_check_unix_secs": …, "tick_secs": 15}`. `run` writes it after each pass with its
`--tick-secs`; `once` writes it with 15. A pass writes it only when it read all run files; a pass
with a read error keeps the old time. An empty or missing `runs/` folder is a complete pass.
