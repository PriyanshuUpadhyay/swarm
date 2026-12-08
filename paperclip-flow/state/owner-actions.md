# Flow state: the owner's answers to runs and requests

Part of the Flow state contract. [`../STATE.md`](../STATE.md) owns the rules for all files and the file table;
[`runs.md`](runs.md) owns `needs-you.json`, whose entries these answers close. The held push answer
is in [`push.md`](push.md).

## Start again

"Start again" is offered on an open `stopped`, `wrapper_gone`, `failed` or `no_account` entry of
a settled run (Decision 5 A; owner decision m25 for `no_account`, whose run home is gone, so the
task starts fresh), never on `cost_limit` (H-14). It is library code (`restart::start_again`) that
serve calls, with the board key (no key in `local_trusted`) and one 10 s deadline, cancel first
(`phase0/step3-restart.md`, "API call sequence that works"):

1. Under `needs-you.lock`: find the entry; read `restarts/<run_id>.json`. With `new_issue_id` in
   it, mark the entry and stop. Else write it: `{"old_issue_id", "old_issue_key",
   "idempotency_key": "flow-restart:<old issue id>:<run_id>", "at_unix_secs",
   "assignee_agent_id": null, "new_issue_id": null, "new_issue_key": null}`.
2. `GET /api/issues/<old>`: `companyId` must be `company_id`, `projectId` `project_id`, and
   `status` `blocked` (`cancelled` too on a repeat, when the record existed). The assignee goes
   into the record, because the cancel clears it.
   `GET /api/companies/<co>/heartbeat-runs?agentId=<assignee>&limit=1000`, rows of the old issue
   (`issueId`, `contextSnapshot.issueId` or `contextSnapshot.taskId`): none may be `queued`,
   `scheduled_retry` or `running`. The list is newest first by `createdAt`, with no further page
   and no issue filter, and a run of the old issue is never older than the issue. A full page of
   1000 (Paperclip's largest) proves it only when its oldest run is older than the old issue's
   `createdAt`. An answer that cannot prove it stops Start again before the cancel: one that is
   not a list fails as a Paperclip read, and a full page of newer runs says that the agent has
   more runs since the task than Paperclip lists. `GET /api/issues/<id>/live-runs` is not
   used: it matches the `issueId` column only (some runs carry the issue in
   `contextSnapshot` alone) and leaves out `scheduled_retry`.
3. `PATCH /api/issues/<old>` `{"status":"cancelled","assigneeAgentId":null}`: 2xx with `status:
   "cancelled"`, else nothing is created.
4. `POST /api/companies/<co>/issues` with the old title, description, project, parent and
   assignee, `status: "todo"` and the idempotency key: 201 with a new ID, or 200 with
   `deduplicationReason: "idempotency_key"`. Any other answer, such as 200 `recent_open_title`,
   is a failure.
5. The record gets `new_issue_id` and `new_issue_key`; the entry gets `restarted_issue_id`,
   `restarted_issue_key` and `handled_unix_secs`. It is in the Handled fold with no Undo.
6. `POST /api/issues/<old>/comments` "Started again as <new key> by swarm (old run <run_id>)."
   A failure here is reported, not an error.

A repeat after a crash or timeout runs the same steps with the same key. The record has IDs and
the key only; no title or description. A restarted child of a tree keeps its old slot, so the new
child may settle `tree_limit` (the dialog says so).

## Ask-first requests

flow-watchdog's tick runs a sweep after its run pass and its `watchdog.json` write, with one 5 s
deadline, when `company_id` and `paperclip_api_url` are set. A sweep error is one stderr line and
changes nothing else.

- It lists `GET /api/companies/<co>/tools/action-requests?status=pending` with the read key
  (Decision 7 A; proofs P3: a viewer may list), no key in `local_trusted`. Paperclip answers
  every pending request of the company at once, with no page or limit (its
  `listActionRequests`), so a request missing from the list is no longer pending.
- Only Flow's requests count: a new request's issue (`GET /api/issues/<issueId>`, read key) must
  be in `project_id`. A request with no issue, or on another project's issue, gets no entry and
  no decline, also when the company holds other projects; flow-watchdog does not read it again
  until it restarts. An issue read that Paperclip refuses, or that is sent and fails, is tried again
  at the next pass; after three failed reads the request is read once an hour (one stderr line),
  so 20 such requests cannot fill every pass. A read that the pass's spent deadline stops
  before it is sent ends the pass and counts nothing. flow-watchdog forgets a request once it
  leaves the list.
- Each Flow request gets one `ask_first` entry; its `at_unix_secs` is the request's `createdAt`
  (RFC 3339, `Z` or an offset). An unreadable `createdAt` counts from the time Flow first saw the
  request. A pass checks and adds at most 20 new requests, in one Needs-you write.
- A Flow request older than `ask_first_deadline_secs` is declined with the board key:
  `POST /api/tool-gateway/action-requests/<id>/decline` `{"companyId", "reason": "swarm: no
  answer within N min"}`, at most 20 in a pass. On 2xx its entry is handled with the cause
  `declined: no answer within N min`. The decline is sent whether or not the entry is handled.
  A failed decline is one stderr line at its first failure; after three it is left to the owner
  until flow-watchdog restarts.
- An invalid `ask_first_deadline_secs` fails only the sweep (one stderr line); other readers of
  `config.json` do not read it.
- An open entry whose request is no longer in the list (answered in Paperclip, or expired) is
  handled.
- The owner's answer from the page (`ask::answer`) posts `approve` `{"companyId",
  "rememberAction": false}` or `decline` `{"companyId"}` with the board key and handles the entry
  on 2xx. Paperclip's 409 means the request is no longer pending.

## Limit: the trigger bearer is rotated before it is stored

The setup step "Create agent and routine" rotates (or makes) the routine trigger's bearer in
Paperclip first, and only then stores it in Keychain (`swarm-flow-trigger-bearer`) and writes
`receiver.json`. Paperclip shows a bearer once, so there is no older bearer to restore. When the
store or the write fails after the rotate, the old bearer no longer fires the trigger. Recovery:
run the step again; with no stored item, or a `receiver.json` that names another trigger, it
rotates again and stores the new bearer. When the receiver still gets 401 from the trigger with
the same trigger saved, delete the Keychain item (`security delete-generic-password -s
swarm-flow-trigger-bearer`) and run the step again.
