# Flow state: the owner's answers to runs and requests

Part of the Flow state contract. [`../STATE.md`](../STATE.md) owns the rules for all files and the file table;
[`runs.md`](runs.md) owns `needs-you.json`, whose entries these answers close. The held push answer
is in [`push.md`](push.md).

## Start again

"Start again" is offered on an open `stopped`, `wrapper_gone` or `failed` entry of a settled run
(Decision 5 A), never on `cost_limit` (H-14). It is library code (`restart::start_again`) that
serve calls, with the board key (no key in `local_trusted`) and one 10 s deadline, cancel first
(`phase0/step3-restart.md`, "API call sequence that works"):

1. Under `needs-you.lock`: find the entry; read `restarts/<run_id>.json`. With `new_issue_id` in
   it, mark the entry and stop. Else write it: `{"old_issue_id", "old_issue_key",
   "idempotency_key": "flow-restart:<old issue id>:<run_id>", "at_unix_secs",
   "assignee_agent_id": null, "new_issue_id": null, "new_issue_key": null}`.
2. `GET /api/issues/<old>`: `projectId` must be `project_id`, and `status` `blocked` (`cancelled`
   too on a repeat, when the record existed). The assignee goes into the record, because the
   cancel clears it. `GET /api/companies/<co>/heartbeat-runs?agentId=<assignee>`, rows of the old
   issue: none may be `queued`, `scheduled_retry` or `running`.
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
  (Decision 7 A; proofs P3: a viewer may list), no key in `local_trusted`.
- Each pending request gets one `ask_first` entry; its `at_unix_secs` is the request's
  `createdAt`.
- A request older than `ask_first_deadline_secs` is declined with the board key:
  `POST /api/tool-gateway/action-requests/<id>/decline` `{"companyId", "reason": "swarm: no
  answer within N min"}`. On 2xx its entry is handled with the cause `declined: no answer within
  N min`. The decline is sent whether or not the entry is handled.
- An open entry whose request is no longer in the list (answered in Paperclip, or expired) is
  handled.
- The owner's answer from the page (`ask::answer`) posts `approve` `{"companyId",
  "rememberAction": false}` or `decline` `{"companyId"}` with the board key and handles the entry
  on 2xx. Paperclip's 409 means the request is no longer pending.
