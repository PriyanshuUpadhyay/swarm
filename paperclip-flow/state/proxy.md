# Flow state: the agent's Paperclip proxy and the board key

Part of the Flow state contract. [`../STATE.md`](../STATE.md) owns the rules for all files and the file table.

## `flow-proxy --state-dir DIR`

An agent run reaches Paperclip only through `flow-proxy` (build plan of 2026-12-04, Decision 2). It
runs as its own LaunchAgent (`scripts/launchd.sh`), like the receiver and the watchdog.

**Addresses.** It listens on `agent_api_url` of `config.json`, a loopback `http://IP:PORT`, and
sends to `paperclip_api_url`. Without a valid value for either, it exits 1 and listens on nothing.
[`runs.md`](runs.md#configjson) owns the text of `agent_api_url`; flow-proxy reads it through
`Config::read` and also needs an IP, not `localhost`, because it binds that address.

**Checks, in this order.** Each refusal is JSON `{"error": "<text>"}`, and Paperclip gets no call.

| Request | Answer |
|---|---|
| `Host` is not the `agent_api_url` authority | 403 `swarm proxy: host not allowed` |
| no single `Authorization: Bearer <token>` | 401 `swarm proxy: bearer required`, with `WWW-Authenticate: Bearer` |
| a route not in the list below | 403 `swarm proxy: route not allowed` |
| a request body that does not arrive within 10 s | 408 `swarm proxy: request body timed out` |
| a request body above 8 MiB | 413 `swarm proxy: body too large` |
| a request body that cannot be read, such as a bad chunk | 400 `swarm proxy: request body unreadable` |
| an issue write whose bearer is not a run JWT with a `run_id` | 403 `swarm proxy: bearer is not a run token` |
| an issue write for a run with no run file | 403 `swarm proxy: swarm did not start this run` |
| an issue write for a run that ended | 403 `swarm proxy: run has ended` |
| an issue write whose run file cannot be read or names another run | 503 `swarm proxy: run file unreadable`, with `Retry-After: 5` |
| a checkout of an issue that is not the run file's `issue_id` | 403 `swarm proxy: checkout is only for the run's own issue` |
| a new issue after the run's 20th | 429 `swarm proxy: this run has reached its limit of 20 new issues; the limit is per run`, with `Retry-After` |
| a new issue whose count file cannot be read | 503 `swarm proxy: issue count unavailable`, with `Retry-After: 5` |

Routes (`:id` is a lowercase UUID; a query string passes):

| Method | Path | Kind |
|---|---|---|
| POST | `/api/tool-gateway/sessions` | open |
| GET | `/api/tool-gateway/tools` | open |
| POST | `/api/tool-gateway/tools/call` | open |
| GET | `/api/agents/me` | open |
| GET | `/api/issues/:id`, `/api/issues/:id/comments`, `/api/issues/:id/heartbeat-context` | open |
| PATCH | `/api/issues/:id` | issue write |
| POST | `/api/issues/:id/comments` | issue write |
| POST | `/api/issues/:id/checkout` | issue write, only the run's own issue |
| POST | `/api/companies/:id/issues` | issue write, new issue |

**Issue writes.** The proxy reads `run_id` from the run JWT's payload. It does not check the
signature: Paperclip does, so a changed claim fails there. A write passes only when
`runs/<run_id>.json` reads as an object with that `run_id` and `settled` null, and no
`runs/<run_id>.json.settled` exists. A token with no `run_id`, a missing file, or an unreadable file
refuses the write (fail closed). An unreadable file is a fault on swarm's side, so it is 503 with
`Retry-After: 5`, and a client may try again; the other refusals are final.

**Checkout.** `POST /api/issues/:id/checkout` takes the issue for the caller, so it passes only
when `:id` equals the run file's `issue_id` (owner decision m21). It is not a new issue and takes no
place in the run's limit. Other routes that the Paperclip skill names, such as release, documents,
interactions, agent management and secrets, stay refused.

**Inbox.** `GET /api/agents/me/inbox-lite` stays refused (owner decision m21). It lists each
open issue assigned to the run's agent, and PATCH and comments pass for any issue while the run is
active, so with it a run could find and change a queued issue of the same agent, which that
issue's next run reads as its task.

**New issues.** One run may create at most 20 issues through the proxy (owner decision of
2026-12-04). A `POST /api/companies/:id/issues` that passes the checks above takes a place once the
proxy has its whole body, and keeps it while the create is with Paperclip. It counts only when
Paperclip makes the issue: a 2xx answer, or no answer within the call limit (the issue may exist).
The call and its count go on when the agent's client leaves before the answer, because Paperclip
may still make the issue. A stop does not wait for such a create: when the stop ends, flow-proxy
counts every create that is still with Paperclip as made, also one with a forged token (fail
closed). Any other answer gives the place back, so a create with a forged or
unsigned token, which Paperclip refuses, is not counted in another run's limit. A create is
refused with 429 when the counted issues and the places taken reach 20. The limit never resets while
the run lives, so `Retry-After` is the seconds until the run's own time limit ends
(`deadline_unix_secs` of the run file, at least 1); a run file with no deadline gets no
`Retry-After`. The count is `runs/<run_id>.issues`, `{"created": N}`, next to the run file, so a
restart of flow-proxy keeps it; places are kept in memory only. Only flow-proxy writes the count,
one change at a time. If it cannot write the count after Paperclip made an issue, the agent still
gets Paperclip's answer, the count is one short, and the log says
`flow-proxy: swarm proxy: issue count unavailable: a made issue was not counted`. Open routes do
not check the run file; Paperclip refuses new gateway sessions for a run that is not active.

Limit: the proxy does not check the token's signature, so a create with a forged token that names
a live run holds a place until Paperclip refuses it, which is Paperclip's answer time. A client on
loopback that sends many such creates at once can make a real create of that run get 429 in that
time, and the 429's `Retry-After` runs to the end of the run.

**What goes to Paperclip.** The method, path and query, and only the request headers
`Authorization`, `Content-Type`, `Accept`, `X-Paperclip-Run-Id` and
`X-Paperclip-Tool-Gateway-Token` (the tool routes need it). `Host` comes from
`paperclip_api_url`. Other headers stay at the proxy, because Paperclip trusts some of them for its
host and auth checks (`X-Forwarded-Host`, `X-Paperclip-Cloud-*`). The answer returns with its
status, body and headers, except hop-by-hop headers.

**Limits.** Request and answer bodies up to 8 MiB (413 or 502 above). A request body must arrive
within 10 s (408); a body that cannot be read, such as a bad chunk, is 400. Then the call to
Paperclip has its own limits: connect 5 s, whole call 300 s (504). So one request can take about
310 s. Paperclip down: 502. No HTTP proxy from the environment, and no redirect is followed.

**Stop.** The first SIGTERM or SIGINT stops new connections and waits for the open connections, so a
client that still waits gets its answer. It does not wait for a create whose client left; it counts
that create as made (see "New issues"). A second signal ends the process at once, and it and a
kill count no create that is still with Paperclip. `flow-receiver` takes the same two signals.

**Log.** One stderr line per answered request: `flow-proxy: METHOD PATH -> STATUS`. No query,
header or body. A request whose client left before the answer writes no line, also a create that
counts.
The only other line is the uncounted-issue line above.

## `flow-watchdog --state-dir DIR paperclip-auth [--keychain FILE] [--rotate]`

Makes the Paperclip board key with no browser and keeps it only in the Keychain item
`swarm-flow-board-key` (Decision 3). The same run makes the read key that `swarm serve` reads the
board with, `swarm-flow-read-key` ([`page-api.md`](page-api.md)). `--keychain` names a keychain file; the default is the login
keychain. Tests use a scratch one. `config.json` must have `paperclip_api_url` and `company_id`.

**Why two runs.** The owner's Paperclip ran in `local_trusted` mode. Each such start makes its
`local-board` user an instance admin and a member of every company, and that user cannot sign in
once the mode is `authenticated`. Paperclip then makes no bootstrap invite, because an admin exists.
So the owner runs the command once before the switch and once after it:

1. While Paperclip is in `local_trusted` mode: `flow-watchdog --state-dir DIR paperclip-auth`. It
   stores a key of `local-board` (the bridge key) and prints that the next step is the switch.
2. Switch Paperclip to `authenticated` mode and restart it. At this start Paperclip prints a
   one-time `BOARD CLAIM REQUIRED` URL, because `local-board` is its only admin; it is not needed.
   After step 3 a later restart prints none.
3. Run `flow-watchdog --state-dir DIR paperclip-auth` again. It prints
   `board key stored in Keychain item swarm-flow-board-key, read key in swarm-flow-read-key`.

If the switch came first, put Paperclip back in `local_trusted` mode for step 1.

| Keychain item | Holds |
|---|---|
| `swarm-flow-board-key` | the board key; the kill switch reads it |
| `swarm-flow-admin-login` | `<email> <password>` of the swarm-flow account, which owns the key |
| `swarm-flow-read-key` | the read key of `swarm serve`; a key of the read account |
| `swarm-flow-read-login` | `<email> <password>` of the read account, which owns the read key |
| `swarm-flow-bridge-key` | the bridge key, from step 1 until step 3 revokes it |
| `swarm-flow-keychain-check` | a scratch value, written, read back and deleted at each start |

Each item has the account `swarm-flow`. A write adds the item or changes it in place, and then
deletes the items of that name with another account, so a read never finds no item and no other
item shadows it. The value is read back, because `security -i` exits 0 also when its command
fails. The value goes on `security -i`'s stdin, never in argv, a file or a log.

**Each run.** Every HTTP call has 10 s.

1. It takes `paperclip-auth.lock` in `DIR`. While another run holds it, it stops with
   `another paperclip-auth run is active`.
2. `GET /api/health` gives the mode.
3. It writes, reads back and deletes `swarm-flow-keychain-check`. If Keychain does not keep the
   value (for example a locked keychain), it stops before any account or key exists.
4. In `local_trusted` mode: `POST /api/board-api-keys` with no credential makes a key of
   `local-board` named `swarm-flow-bridge`, with Paperclip's default expiry of 30 days. It goes to
   `swarm-flow-bridge-key`, and earlier keys named `swarm-flow-bridge` are revoked. `--rotate`
   stops here: there is no board key in this mode.
5. In `authenticated` mode, the swarm-flow account:
   - With no `swarm-flow-admin-login`, it stores a new login,
     `swarm-flow-<random>@swarm.invalid` and a random password, before the account exists.
   - It signs in (`POST /api/auth/sign-in/email`). If Paperclip answers 401, it signs up the
     account (`POST /api/auth/sign-up/email`) with that login.
   - `GET /api/cli-auth/me` must show an instance admin with `company_id` in `companyIds`. If not,
     the bridge key calls `POST /api/admin/users/:id/promote-instance-admin` and
     `PUT /api/admin/users/:id/company-access` with the account's companies and `company_id`.
     Without a bridge key, it stops and says to do step 1.
6. `POST /api/board-api-keys` makes a key named `swarm-flow` with `expiresAt: null`, so it never
   expires (owner decision of 2026-12-04; Paperclip's default is 30 days). With `--rotate`, the key
   in `swarm-flow-board-key` makes it instead of a session (step 5 is skipped). `--rotate` stops
   first if that key does not belong to the account of `swarm-flow-admin-login`.
7. `GET /api/cli-auth/me` with the new key alone must answer `isInstanceAdmin: true`,
   `company_id` in `companyIds`, `source: "board_key"` and the new key's `keyId`.
8. The key goes to `swarm-flow-board-key`.
9. It revokes the key that `--rotate` replaced and the account's other keys named `swarm-flow`.
   Keys with another name, such as a person's CLI login, stay. Then the bridge key revokes itself,
   and `swarm-flow-bridge-key` is deleted.
10. The read account, `swarm-flow-read-<random>@swarm.invalid`. Paperclip 2026.1117.0 has a
    company role that can read and not write: `viewer` (`assertCompanyAccess` in
    `routes/authz.js` refuses a viewer's write with `Viewer access is read-only`). So the read key
    is a key of a second account that is a viewer of `company_id` only, not a second key of the
    swarm-flow account, which is an instance admin.
    - If `swarm-flow-read-key` holds a key that Paperclip takes and that belongs to the account of
      `swarm-flow-read-login`, that key makes the new key. Otherwise the account signs in, or signs
      up, as in step 5, with `swarm-flow-read-login`. Paperclip allows 3 sign-ins in 10 s; a
      `HTTP 429` from a sign-in means: wait 10 s and run the command again.
    - If `GET /api/cli-auth/me` does not show an active `viewer` membership of `company_id`, the new
      board key calls `PUT /api/admin/users/:id/company-access` with `company_id` only, finds the
      membership in `GET /api/companies/:id/members`, and sets
      `PATCH /api/companies/:id/members/:member` `{"membershipRole": "viewer"}`. An account that is
      an instance admin stops the run, because its key could write.
    - `POST /api/board-api-keys` makes a key named `swarm-flow-read` with `expiresAt: null`. The new
      key alone must show the viewer membership, `source: "board_key"` and its own `keyId`. It goes
      to `swarm-flow-read-key`, and the account's other keys named `swarm-flow-read` are revoked.
    Each run, `--rotate` too, makes a new read key and revokes the old one.

**A run that stops part way.** Each step can run again, so the same command repairs it; no item
needs a change by hand. A login stored before a failed sign-up signs up on the next run. A stored
login whose password Paperclip refuses also gets 401 at sign-in, and then its sign-up fails; the
error names both causes. An account
that is not yet an admin or a member gets the grant on the next run, while the bridge key is in
Keychain. A key that a failed run made, but did not store, is revoked by name on the next good run.
A failure after step 8 says that the new key is stored; run the command again to revoke the old
keys and the bridge and to make the read key. A read account that is not yet a viewer gets the role
on the next run.

**Web sign-in in an emergency.** The swarm-flow account is the only admin that can sign in
(`local-board` stays an admin but has no password), and no person has a Paperclip web sign-in of
their own. To sign in to the web UI at `paperclip_web_url`, read
the login with `security find-generic-password -s swarm-flow-admin-login -w`; it prints the email,
a space, and the password. Use that sign-in to invite a person, then keep the login in Keychain.

**Install order.** `flow-proxy` exits 1 when it cannot use `config.json`, and launchd would start
it again every 30 s. So `scripts/launchd.sh install` (also with `--dry-run`) runs
`flow-proxy --state-dir DIR --check-config` after it installs the binaries and before it changes
any job. That reads `config.json` exactly as a start does; on any refusal, install stops with exit 1
and shows flow-proxy's reason. The `proxy` row of the Flow page's Setup panel writes
`agent_api_url` (the `http://IP:PORT` where flow-proxy listens), after the `paperclip` and `company`
rows; `state/runs.md`, "Setup in progress", names that writer.
