---
name: state-machine-review
description: Check state transitions and recovery. Use when a workflow stalls, repeats work, accepts stale results, or needs safer retries, cancellation or restart.
---

# State machine review

Find the shortest sequence that breaks a user promise. Fix the decision that permits it, not every caller. If asked only to review, show the smallest proposed change instead of editing.

## First principles

- **State is the history needed for the next decision.** If two histories look identical but require different actions, find the missing fact. If existing facts and time determine the answer, derive it. Don't add a stored flag just to give it a name.
- **Safety:** what must never happen, even twice or late? **Progress:** what must eventually happen, who makes it happen, and under what assumptions? Refusing all work satisfies many safety checks.
- **A request is not an outcome.** A timeout means you stopped waiting. It doesn't tell you whether a remote write happened.

## Work one flow at a time

1. **Choose the promise.** Start with a user-visible failure or expensive repeat. State one forbidden outcome and one required outcome. When choosing among risks, prioritize irreversible loss, duplicates and stranded work over code style.
2. **Trace real callers to the write.** Follow the normal path and a second entry such as a timer, webhook, retry, restored row or operator command. Keep authentication and input validation at each boundary. Locate the authoritative write, external effect, acknowledgement and next wake-up. Cite paths and lines. Do not invent a missing guard before checking downstream code.
3. **Write only the rows that change the answer.** Use: current facts + event → decision → durable change → next actor or terminal reason. Split ambiguous booleans only when the caller must act differently. Keep independent lifecycles separate; name any rule tying them together.
4. **Follow the next read.** After the write, run the decision that selects what the user gets next. Can a cache, fallback or older record undo the fix? For each empty result, state what the next reader may select. If a fallback is for records that never migrated, prove that no migration occurred. An empty active list after retirement or a failed lookup is not that proof.
5. **Change one decision.** Prefer deletion, an existing domain function, a guarded write or a small exhaustive switch. Preserve valid paths. Don't add a framework, schema, queue or retry policy by default. If the fix changes who owns data, what users observe, or what happens on failure, identify the choice before proceeding.
6. **Prove and stop.** Run the same probe before and after the change. Also check ordinary success and one case that must stay unchanged. In review-only mode, use existing evidence or describe the proposed check without editing. Use the real engine and controlled time where practical. Follow repository test rules. If you cannot run it, mark the result unverified and give the exact remaining check. Do not report a model or query as a production reproduction.

## Choose the probe, not the whole checklist

| Risk | Shortest useful challenge | Rule to enforce |
|---|---|---|
| Retry or two entry points | Submit the same intent twice; then submit a genuine new intent | Reuse the first result only for the same authorized operation. Reject conflicting reuse. |
| Late result | Finish A before and after replacing it with B; replay A's result | Match the active version at the write. Replacement must establish a usable B even if A failed first. Reject stale or repeated writes without changing B. |
| Crash after sending | Interrupt after the destination acts but before acknowledgement | Reconcile by operation ID. Without evidence or safe replay, expose the unknown result to a recovery owner. |
| Cancellation | Cancel during backoff, then separately during the call | Prevent obsolete starts and stale commits. Account for any external action already taken. |
| Queue stops | Try batch size + 1; then a full page of blocked items | Ready work has a bounded next turn. Blocked work neither spins nor starves later work. |
| Restore | Load yesterday's data under today's code | Validate or migrate it. Never interpret an unknown state as permission to act. |

For a race, check both orders, a duplicate and the ordinary success path. Distinguish transient errors from permanent rejection. Show the exact expected selection and write count. If identity can be reused (A → B → A), ask whether a generation is needed. Check every writer before changing its contract.

A retry needs a budget and an owner. A pending item needs a wake-up. A terminal item needs a reason. Don't trade a stall for a busy loop.

## Return a small change, not an essay

Lead with **what breaks → smallest change → evidence**. Show one numbered trace or a before/after table, affected files, and a remaining limit. If nothing broke, say exactly which sequence held. For a wider request, list at most three independent follow-ups in priority order. Generalize only after a second real flow needs the same rule.

For a queue, read [the Thine worked example](references/thine-reports.md). For a quality target, use [the measurement guide](references/measure.md). Neither file is needed for an ordinary local transition.
