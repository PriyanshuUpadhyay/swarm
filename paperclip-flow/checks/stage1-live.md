# Stage 1 live checklist

Do not use this checklist until the Track E review is approved and the stage-0
gate has passed. Each numbered step that writes outside scratch needs the
owner's approval at that time. Record each result and its proof. Do not
enable automation writes to Slack, Linear or GitHub. Only the owner makes
the pilot fixture changes below. Do not run a real agent CLI.

1. **Paperclip company and grant.** Open the owner's Paperclip at its loopback
   address. Create a company used only by Flow and a project for the one approved
   Thine repo. Create one process-adapter agent. Add a Block rule to the
   company's tool-access policies to deny the broad default grant for that agent. Read the
   saved policy back under Company → Tools → Policies. Before the first
   webhook wake, use a manually started, script-only Paperclip run for that
   agent. In the run, use its assigned bearer and run ID with
   `POST /api/tool-gateway/sessions` and `{"runId":"<run ID>"}`. Use the returned
   token in the `x-paperclip-tool-gateway-token` header for
   `POST /api/tool-gateway/tools/call` with
   `{"tool":"<known read-only tool from that grant>","parameters":{},"timeoutMs":8000}`.
   Use a harmless tool that accepts an empty object, or supply its required
   read-only parameters. Do not print either bearer or pass it in argv.
   Record HTTP **403** and `reasonCode: deny_policy_block`. A policy preview,
   a missing-credential 401, or a tool call that ran is not proof. Restore
   the script agent command to the wrapper in step 2 after the probe. If
   the deny cannot be proved, stop here.

2. **Script agent and routine.** In the Flow company, set the pilot agent's
   command to the absolute
   `$HOME/.swarm/flow-bin/bin/flow-wrap` path and its arguments to
   `--state-dir <absolute home>/.swarm/flow --time-limit-secs 1800 -- /usr/bin/true`.
   Use that agent as the assignee of one routine in the Flow project. Set its
   concurrency policy to `always_enqueue`, its activity gate to `always` and
   its webhook signing mode to `bearer`. Read the routine back and record the
   company, project, routine ID and trigger public ID, and the policy values.
   The public ID is in the fire URL; it is not the trigger row ID. Keep the
   bearer only in memory until it is in Keychain.
   The Flow project's workspace folder is the trusted clone: a full git
   clone in the owner home with a remote `origin` that the owner's ssh-agent
   or gh login can push to. Each run that changes something pushes only the
   branch `flow/<run_id>` there, never `main` and never forced (owner
   decision m15). A run whose commits change a CI file, or a clone with no
   `origin`, pushes nothing and waits in Needs-you; answer it with
   `flow-watchdog --state-dir <absolute home>/.swarm/flow approve-push <run_id>`
   or `refuse-push <run_id>`, and record the branch that appears on the remote.

3. **Credentials and state files.** Check the owner's mode with
   `curl --fail http://127.0.0.1:<port>/api/health` and record only
   `deploymentMode`. In `local_trusted`, add no board/read key. For
   `authenticated`, if approved, follow `state/proxy.md` (`flow-watchdog
   paperclip-auth`, once before the switch and once after it): it makes the
   board key for company pause/resume and a read key of a viewer account for
   routine and board reads, and stores both with their logins
   (`swarm-flow-admin-login`, `swarm-flow-read-login`) in Keychain. Do not put any secret in history, argv, a
   state file, a plist, or the check record. Use macOS Keychain Access to save
   each item as a generic password and allow `/usr/bin/security` in its Access
   Control list. The services are `swarm-flow-linear-secret`,
   `swarm-flow-slack-app-token`, and `swarm-flow-trigger-bearer`; optional
   authenticated services are `swarm-flow-board-key`, `swarm-flow-read-key` and
   their two login items.
   For each item, prove presence without printing its value:
   `/usr/bin/security find-generic-password -s <service> >/dev/null`.

   Write `$HOME/.swarm/flow/config.json` from
   `paperclip-flow/tests/fixtures/state/config.json`. Set the approved
   `repo`, `base_branch`, `project_id`, `company_id`, `paperclip_web_url`
   and loopback `paperclip_api_url`. Keep the `tree_task_limit` seed (12 in
   the example fixture) until Track F adds its enforcement.
   Write `receiver.json` from the adjacent fixture. Replace all fake values
   with approved organization, team, trigger-label and terminal-state IDs from
   Linear; and the approved Slack workspace and public channel IDs. Set
   `paperclip_api_url`, `routine_id`, `routine_trigger_id` and loopback
   `listen`. Read both files back and verify IDs, origin and the absence of
   credentials. Do not use a public address for either origin.

4. **Slack grants and Linear hook.** In the Slack App dashboard, enable Socket
   Mode and make an app-level token with `connections:write` only. In OAuth &
   Permissions, set only the read bot scope `channels:history`; in Event
   Subscriptions, select `message.channels`. Install it only in the pilot
   workspace and invite the bot to the approved public channel. Read the app
   token's grants in Basic Information. Separately call `POST
   https://slack.com/api/auth.test` with the temporary bot bearer, supplied to
   curl in its standard-input config, and record the `x-oauth-scopes` header.
   A `chat:write` or any other bot `*:write` scope fails the gate. Do not save
   the bot token; the receiver uses only the app-level token.

   In Linear Settings → API → Webhooks, create one webhook for Issues and only
   for the approved team, at `https://<linear-host>/linear`. Use the signing
   secret in Keychain. Leave the webhook disabled until the tunnel and jobs
   below pass. Record the scope and URL, not the signing secret.

5. **Tunnel and method rule.** With approval, use
   `$HOME/.local/bin/expose define flow-linear "$FLOW_HOST" 39010 no`,
   where `FLOW_HOST` is the owner-approved host and the receiver binds to
   port 39010. The installed helper can return 1 after writing a non-gated
   entry; read back the one entry instead of defining it again. Add this line
   to `$HOME/.cloudflared/expose.paths`: `<linear-host> ^/linear$`. In the zone's
   [Cloudflare WAF custom rules](https://developers.cloudflare.com/waf/custom-rules/create-dashboard/),
   create a Block rule with this expression:
   `(http.host eq "<linear-host>" and (http.request.method ne "POST" or http.request.uri.path ne "/linear"))`.
   Confirm deploy separately. The rule is needed because the tunnel path rule
   does not check the method. Run `$HOME/.local/bin/expose flow-linear`.
   Read back the generated ingress for this host:

   ```yaml
   - hostname: <linear-host>
     path: "^/linear$"
     service: http://localhost:39010
   - hostname: <linear-host>
     service: http_status:404
   ```

   Use `curl -sS -o /dev/null -w '%{http_code}\n' "https://$FLOW_HOST/linear"`
   (GET) and
   `curl -sS -o /dev/null -w '%{http_code}\n' -X POST "https://$FLOW_HOST/api/health"`.
   Both must be denied at the edge. Also probe `POST /api/flow` and
   `POST /linear/`; neither must reach the receiver. Check the ingress has no
   Paperclip or serve mapping for this host. When the jobs are up, only
   `POST /linear` with an invalid signature should reach the receiver and get
   its 401. Use the WAF configuration and ingress together as proof.

6. **LaunchAgents.** Install has three jobs: `flow-receiver`, `flow-watchdog`
   and `flow-proxy`. First check that `config.json` has `agent_api_url`, the
   loopback `http://IP:PORT` where flow-proxy listens (by hand, after Phase 1
   lands; `state/proxy.md`, "Install order"). Without a value that flow-proxy
   can use, install stops with exit 1, prints flow-proxy's reason and changes
   no job. From this checkout, run
   `paperclip-flow/scripts/launchd.sh install` after approval. This installs the
   locked binaries under `$HOME/.swarm/flow-bin` and loads each job.
   `launchctl print gui/$(id -u)/io.github.priyanshuupadhyay.swarm.flow-receiver`
   and the matching `flow-watchdog` and `flow-proxy` jobs must show the stable binary,
   `--state-dir`, no credential, and a running process. The flow-proxy job
   must listen on the `agent_api_url` port (`lsof -nP -iTCP:<port> -sTCP:LISTEN`). Read `sources.json`:
   both configured sources should reach `listening`. Read `watchdog.json` twice
   across one 15 s tick: its time must advance. With approval, use `launchctl kill SIGKILL
   gui/$(id -u)/io.github.priyanshuupadhyay.swarm.flow-receiver`; record a new PID
   and restored listening state after the 30 s throttle. After an approved log
   out and log in, verify the three jobs again. Paperclip and the tunnel are not
   managed by these LaunchAgents.

7. **Wakes and filters.** Enable the Linear webhook and add the approved label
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

8. **Overlapping wakes and stop.** With approval, change the script agent's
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

9. **Final secret and status check.** In a local check that never prints secret
   values, compare the Keychain values against the state files, the three
   plists, the three job logs, `ps -axww -o command` and the three `launchctl print` results.
   Record counts of matches by surface, not values; all must be zero. If the
   receiver or Mac was down, record whether Linear retried, whether its
   timestamp was fresh, and whether the receiver accepted the retry. Do not
   claim Linear always retries. The same user's processes can still read the
   login Keychain; that risk needs a new check before stage 3a.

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
