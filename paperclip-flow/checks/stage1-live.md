# Stage 1 live checklist

Do not use this checklist until the Track E review is approved and the stage-0
gate has passed. Each numbered step that writes outside scratch needs the
owner's approval at that time. Record each result and its proof. Do not
enable automation writes to Slack, Linear or GitHub. Only the owner makes
the pilot fixture changes below. Do not run a real agent CLI until Phase 1b
and 1c have landed.

When the agent's command is a real CLI, it has the shape that the account
switch reads ([`state/account-switch.md`](../state/account-switch.md)):
`--agent claude` with `claude -p <prompt> --output-format stream-json
--verbose ...`, and `--agent codex` with `codex exec --json
--dangerously-bypass-approvals-and-sandbox ... <prompt>`, the prompt last.
Without these, a usage limit settles the run `blocked` with no switch. The
`swarm` on Paperclip's `PATH` must know `swarm accounts pick --skip`; an
older one fails the pick, and the run parks as `no_account`. Before the first
real CLI run, the `accounts` row must read back `ok`: each `--agent` of the
routine's command has an account that swarm picks first (a run passes over
it when its login cannot be used). Record the row's line (names only).

Each setup step is a row of the Setup panel at the top of the Flow page
(`state/page-api.md`, "Setup, push, ask-first and Start again routes"). The
panel writes `config.json` and `receiver.json` and puts each secret in
Keychain; no step here edits those files by hand. No secret goes in shell
history, argv, a state file, a plist or the check record. A secret field in
a setup dialog is a password field, and its value goes only to Keychain.

1. **Paperclip address and mode (row `paperclip`).** Choose "Save address"
   and give the loopback API address of the owner's Paperclip. The row must
   read back `ok` as `<deploymentMode> at <address>`. Record only the
   `deploymentMode`. Keep Paperclip in `local_trusted` until step 5.

2. **Company, project and trusted clone (row `company`).** Choose "Create
   company", while Paperclip is still `local_trusted`. The trusted clone is a
   full git clone in the owner home with a remote `origin` that the owner's
   ssh-agent or gh login can push to. Each run that changes something pushes
   only the branch `flow/<run_id>` there, never `main` and never forced (owner
   decision m15). The row must read back the company name and status, the
   project, the clone folder and `origin owner/repo`. Record the company and
   project IDs.

3. **flow-proxy and the jobs (rows `proxy` and `jobs`).** Choose "Save
   address" in the `proxy` row and give the loopback `http://IP:PORT` where
   flow-proxy will listen. This row comes after rows 1 and 2, because
   `scripts/launchd.sh install` runs `flow-proxy --check-config`, which needs
   `project_id`, `paperclip_api_url` and `agent_api_url`. Then the `jobs` row
   shows "Show steps": with approval, run
   `paperclip-flow/scripts/launchd.sh install` from this checkout. It
   installs the locked binaries under `$HOME/.swarm/flow-bin` and loads
   `flow-receiver`, `flow-watchdog` and `flow-proxy`. Then, once, run
   `sudo paperclip-flow/scripts/agent-user.sh install` (admin password once) and
   `paperclip-flow/scripts/agent-user.sh check`: every row must be `ok`, the last one
   `agent user: ok` ([`state/agent-user.md`](../state/agent-user.md)). Step 7
   reads it back in the panel.
   The `jobs` row must read back `ok`. Also check
   `launchctl print gui/$(id -u)/io.github.priyanshuupadhyay.swarm.flow-receiver`
   and the matching `flow-watchdog` and `flow-proxy` jobs: the stable binary,
   `--state-dir`, no credential, and a running process. The flow-proxy job
   must listen on the `agent_api_url` port
   (`lsof -nP -iTCP:<port> -sTCP:LISTEN`), and the `proxy` row must read back
   `ok`. Read `watchdog.json` twice across one 15 s tick: its time must
   advance. With approval, use `launchctl kill SIGKILL
   gui/$(id -u)/io.github.priyanshuupadhyay.swarm.flow-receiver`; record a new
   PID after the 30 s throttle. After an approved log out and log in, verify
   the three jobs again. Paperclip and the tunnel are not managed by these
   LaunchAgents.

4. **Agent, routine and trigger (row `routine`).** Choose "Create agent and
   routine". The row makes one process-adapter agent that runs
   `$HOME/.swarm/flow-bin/bin/flow-wrap` with `/usr/bin/true`, a routine with
   concurrency `always_enqueue`, activity gate `always` and webhook signing
   mode `bearer`, and its trigger. The trigger bearer goes only to Keychain
   (`swarm-flow-trigger-bearer`), and flow-receiver restarts. Record the agent,
   routine and trigger public IDs and the policy values that the row reads
   back. Prove the Keychain item without printing it:
   `/usr/bin/security find-generic-password -s swarm-flow-trigger-bearer >/dev/null`.

5. **Keys (row `keys`) and the deny probe.** Choose "Make keys" in
   `local_trusted`: it stores the one-time bridge key. Then, outside swarm and
   one time, switch Paperclip to `authenticated` and restart it (see
   `state/proxy.md`); record the command that this install needed. Choose
   "Make keys" again: it makes the board key and the read key and stores both
   with their logins in Keychain (`swarm-flow-board-key`,
   `swarm-flow-read-key`, `swarm-flow-admin-login`, `swarm-flow-read-login`).
   The row must read back `ok`, "Board and read keys stored".

   Then the deny probe. Add a Block rule to the company's tool-access policies
   to deny the broad default grant for the Flow agent. Read the saved policy
   back under Company → Tools → Policies. Use a manually started, script-only
   Paperclip run for that agent. In the run, use its assigned bearer and run
   ID with `POST /api/tool-gateway/sessions` and `{"runId":"<run ID>"}`. Use
   the returned token in the `x-paperclip-tool-gateway-token` header for
   `POST /api/tool-gateway/tools/call` with
   `{"tool":"<known read-only tool from that grant>","parameters":{},"timeoutMs":8000}`.
   Use a harmless tool that accepts an empty object, or supply its required
   read-only parameters. Do not print either bearer or pass it in argv.
   Record HTTP **403** and `reasonCode: deny_policy_block`. A policy preview,
   a missing-credential 401, or a tool call that ran is not proof. If the
   deny cannot be proved, stop here.

6. **Slack, Linear and Cloudflare (rows `slack`, `linear`, `edge`).** Each
   dialog shows its guide and copy buttons. Install order: run step 3's
   `scripts/launchd.sh install` from this checkout before you save Linear.
   The Linear row saves `linear.public_host`, and a flow-receiver built before
   that field refuses the whole `receiver.json`, so Slack and Linear would both
   stop. After a checkout update, install again before you save either row.
   - Slack: create the app from the manifest in the dialog (Socket Mode on,
     bot scope `channels:history` only, event `message.channels`), make an
     app-level token with `connections:write` only, install the app only in
     the pilot workspace and invite the bot to the approved public channel.
     Save the workspace ID, the channel IDs and the app token. The row must
     read `listening` after the receiver restart. The bot-scope gate stays a
     manual check: call `POST https://slack.com/api/auth.test` with the
     temporary bot bearer, supplied to curl in its standard-input config, and
     record the `x-oauth-scopes` header. A `chat:write` or any other bot
     `*:write` scope fails the gate. Do not save the bot token.
   - Linear: make one webhook for Issues and only for the approved team, at
     `https://<linear-host>/linear`. Save the IDs, the public host and the
     signing secret. Leave the webhook disabled until the `edge` row passes.
     Record the scope and URL, not the signing secret.
   - Cloudflare: with approval, run the two lines that the Linear dialog
     shows (`expose define flow-linear <linear-host> 39010 no`, and the
     `expose.paths` line `<linear-host> ^/linear$`). The installed helper can
     return 1 after it writes a non-gated entry; read back the one entry
     instead of defining it again. In the zone's
     [Cloudflare WAF custom rules](https://developers.cloudflare.com/waf/custom-rules/create-dashboard/),
     add the Block rule whose expression the dialog shows, and confirm deploy
     separately. The rule is needed because the tunnel path rule does not
     check the method. Run `$HOME/.local/bin/expose flow-linear`, or "Start
     tunnel" in the `edge` row. Choose "Check edge": `GET /linear` and
     `POST /api/health` must be refused at the edge, and `POST /linear` with
     an invalid signature must get the receiver's 401. Also check that the
     generated ingress for this host has only the `^/linear$` path to
     `http://localhost:39010` and a `http_status:404` fallback, with no
     Paperclip or serve mapping.

7. **Agent user and box probe (rows `agent_user` and `box`).** After step 3's
   `agent-user.sh install`, the `agent_user` row must read back `ok`; before
   it, it shows "Not set up" and "Set up" opens the command to run in
   Terminal.app. Then choose "Run probe" in the `box` row. It must read back
   `ok` with `paperclip: could not connect`, `proxy: HTTP 401` and
   `keychain: denied`. Record the three lines. A `down` row names each failed
   check; do not go on to step 8 until it passes.

8. **Wakes and filters.** Enable the Linear webhook and add the approved label
   to a pilot issue. Check its delivery in `events.jsonl` (`waking`, then one
   `run_started`), exactly one routine run with its issue, and a wrapper
   outcome of `done`. Verify the issue's project and record the delivery,
   routine-run and issue IDs. Send one invalid signature from the public host:
   `curl -sS -o /dev/null -w '%{http_code}\n' -X POST -H 'Linear-Signature: invalid'
   --data '{}' "https://$FLOW_HOST/linear"`. Check 401, one `bad_signature`
   line (the receiver limits these lines to one per interval), and no new run.

   Replay the accepted delivery through loopback with the same
   `Linear-Delivery` ID, a fresh `webhookTimestamp`, and an HMAC-SHA256 of the
   exact bytes with the Linear secret. Use only the needed Issue fields
   (organization, team, issue and label IDs). Read the secret from Keychain in
   the signing process and keep the signed body in memory. Check `duplicate`
   and the same routine-run count. For a separate signed delivery, replace
   `teamId` with an excluded team; check `filtered` and no run. Use the same
   proof for a Slack message in an owner-approved public test channel not in
   `channel_ids`. Invite the bot to that test channel only for this check,
   with approval. Remove it afterward; do not expand its scopes.

   In the approved Slack channel, post a test top-level message and one
   thread reply. Edit a test message once. For each, check the linked delivery
   and that `events.jsonl` does not say `Slack message has no sender workspace`.
   A missing `user_team` for the top-level message or reply blocks sign-off.
   A missing value for the edit is a finding to record. Confirm the thread
   reply and edit do not start a second run.

9. **Overlapping wakes and stop.** With approval, change the script agent's
   CMD temporarily to `/bin/sleep 45`. Label two different pilot issues
   while the first CMD is still working. Before either finishes, record two
   different routine-run IDs and two different issues; neither may coalesce.
   In Flow choose **Stop everything…**, then **Stop everything**. Verify
   `stopped.json`, each group gone, each run settled `stopped`, and each
   stopped Needs-you entry. Record the pause report and check that the company
   is paused. While stopped, send a fresh signed event and verify
   `ignored_stopped` and no routine run. In the Flow-only company, set a pilot
   task to Todo; verify that it starts no wrapper. Choose **Turn on flow…**,
   then **Turn on flow**. Verify the company is active, the flag is gone,
   nothing is replayed, and a new approved event works. Restore
   `/usr/bin/true`. Record any queued or in-flight behavior that the live check
   observed, without assuming that all later Paperclip versions do the same.

10. **A held push.** With approval, use a scratch repo with a scratch remote
    as the trusted clone for this step (row `company` of a scratch company, or
    the pilot project's workspace pointed at the scratch clone). A run whose
    commits change `.github/workflows/x.yml` parks as `ci_change`. Choose
    "Approve push…", then "Approve push": the row shows "Pushing…", then the
    entry closes and `flow/<run_id>` is on the scratch remote. For a second
    such run, choose "Refuse push…": `refs/flow/<run_id>` is gone from the
    trusted clone and nothing is pushed. Record the branch names only.

11. **Ask-first.** With approval, give one harmless tool an ask-first rule in
    the Flow company. Within one flow-watchdog tick (15 s) of a request, the Needs-you list shows an
    `Asks first` entry with the time left. "Approve" runs the tool and wakes
    the agent. For a second request, "Decline…" closes the entry, and a repeat
    decline call of that entry answers 404 "No open ask-first request has this
    ID" (409 `ask_not_pending` comes only when Paperclip answered a request
    whose entry is still open). Leave a third request alone:
    after the 1800 s default deadline, flow-watchdog declines it with
    `swarm: no answer within 30 min`, and the entry moves to Handled. Record
    the request IDs and outcomes only.

12. **Start again.** With approval, change the CMD to `/bin/sleep 45`, start a
    run, and stop it with "Stop…". Wait until the old issue is `blocked` and
    the run is settled. Choose "Start again…", then "Start again". Record one
    new issue, one new run for it, and no run for the old issue in 60 s. The
    old entry is in Handled with "Started again as <new key>" and no Undo.
    Restore `/usr/bin/true`.

13. **Final secret and status check.** In a local check that never prints
    secret values, compare the Keychain values against the state files
    (with `config.lock`, `push-answers/` and `restarts/`), the three plists,
    the three job logs, the serve log, `ps -axww -o command` and the three
    `launchctl print` results. Record counts of matches by surface, not
    values; all must be zero. If the receiver or Mac was down, record whether
    Linear retried, whether its timestamp was fresh, and whether the receiver
    accepted the retry. Do not claim Linear always retries. The same user's
    processes can still read the login Keychain; that risk needs a new check
    before stage 3a.

## Verify Resolve on a lost reply

With approval and only on the pilot, use a temporary loopback test peer that
forwards the receiver's trigger request to Paperclip once and drops its reply.
Configure that same peer to forward `GET /api/health`, `GET /api/routines/<routine_id>`,
and `GET /api/routines/<routine_id>/runs?limit=200`. Before the lost-reply check,
confirm that the routine detail returns the routine's top-level `id` and the
exact trigger `publicId` in `triggers[]` (verified on scratch Paperclip
`2026.1117.0`). Record only those IDs and HTTP status. Restore the direct
setting after this check; do not use the peer for any other company.
Verify the issue exists in the Flow company and is complete before opening the
parked row. Choose **Resolve**, then **Link this run**. Compare the two IDs in
the dialog to Paperclip. Verify the receiver writes one `run_started` result,
then closes the Needs-you entry. Record IDs and the run count only. No second
run should start. If the peer cannot be isolated, do not run this check.

## Stop the pilot

If the owner approves rollback, stop Flow in its page first. Disable the
Linear hook, run `$HOME/.local/bin/expose stop flow-linear`, and use
`paperclip-flow/scripts/launchd.sh remove`. Check the three job labels are gone
and the dedicated hook cannot reach the receiver. Do not remove the edge
Block rule before ingress is gone. Leave Flow state and logs for review.
Remove pilot credentials from Keychain only with separate approval.
