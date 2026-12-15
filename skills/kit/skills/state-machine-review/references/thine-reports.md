# Thine: who wakes the next report?

Snapshot: Thine main at bcfcb25cb. Recheck current code before applying. This is a review example, not a confirmed production outage.

**Promise:** A deliverable report must not need an unrelated future chat message. A busy chat must not cause an immediate retry loop. Assume the scheduler runs and Chat eventually becomes available.

## The counterexample to check

1. Seed 101 eligible reports. No other work or incoming events. The configured batch size is 100.
2. Let the first 100 finish successfully. No other caller requests another pass.
3. Inspect the remaining rows **and** scheduled work. Who wakes report 101?

The original query experiment returned 100 rows, then one eligible row after marking those 100 delivered. The next future retry was null. That proves the query distinction only. It does not establish that every runtime wake-up is absent.

| Follow in Thine | What to verify |
|---|---|
| apps/dataplane/src/task-chat-report-storage.ts:96–125 | Due now and next future retry are different queries. Neither means “all unfinished work.” |
| apps/tasks/src/task-orchestrator.ts:683–725,805–890 | Delivered, intentionally discarded, chat busy, failure recording failed and exhausted can all return false. The loop follows a request flag, not remaining work. |
| apps/tasks/src/task-orchestrator.ts:1788–1845 | Check which conditions retain or cancel a scheduled wake-up. |
| apps/chat/src/index.ts:925–936,1595–1604 | A chat callback can request another pass. Do not assume it always does, or schedule a competing delivery. |
| apps/chat/src/delivery.ts:93–106,178–193 | A finished visible reply can be reused. Keep this protection. |

## Smallest useful change, in order

**First, reproduce at the orchestrator.** Observe the last eligible report, pending callbacks, and reply IDs. If an existing callback reliably covers the case, keep it and stop. A query-only reproduction is insufficient.

**Then separate outcomes only where actions differ.** Illustrative internal decisions, not a new database enum:

| Observation | Next action |
|---|---|
| Delivered or deliberately discarded | Count progress. Do not resend. |
| Chat busy | Let Chat wake the report; verify how a lost callback recovers. |
| Artifact unfinished | Keep the artifact callback and bounded recovery check. |
| Failure saved with retry time | Preserve the existing deadline and retry budget. |
| Could not save failure | Check durable state before repeating any external action. |
| Exhausted | Stop automatic attempts and surface the reason. |

**Finally close the demonstrated gap.** After a full page with progress, check for remaining eligible work and use the existing scheduler for one bounded continuation. Preserve any earlier wake-up. Do not simply loop while the page is full: 100 blocked records could repeat forever. If a blocked prefix hides a later ready item, verify ordering requirements before selecting past it. If strict ordering is required, the blocked head needs a dependable wake-up instead.

| Probe | Expected evidence |
|---|---|
| 100 ready, all succeed | No extra delivery and no unnecessary continuation |
| 101 ready, all succeed | Report 101 delivered without an unrelated event; one saved reply per report |
| 100 waiting, then one ready | No spin; demonstrate the chosen ordering and wake-up policy |
| Restart after reply saved | Same finalized reply ID reused; no second model generation |

No new dependency is necessary to investigate. Apply the same reasoning elsewhere, not the same retry settings.
