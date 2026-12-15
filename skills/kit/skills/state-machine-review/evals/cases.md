## case: token-rotation
Source: Thine 7185743e2^ apps/nudges/src/lib/device-registry.ts:236 and push-manager.ts:716, corrected in 7185743e2.
Task: A push fails after a phone registers a new token. We sometimes stop sending to the new token. The send captures a device and token, then on a dead-token response calls invalidate(deviceId), which marks the current device invalid. The push list falls back to a legacy token when no active devices remain. Show the smallest safe fix and how to check it.
Files: none
Check (script): none
Expect:
- Shows send A, register B, receive failure for A, and proves B must remain eligible.
- Compares the failed token with the stored token at invalidation, not just before sending.
- Distinguishes never registered from all devices invalidated so the legacy fallback cannot revive a dead token.
- Preserves invalidation when the failed token still matches.

## case: notification-loss
Source: Thine 84094c776^ apps/control-plane/src/index.ts:7660–7678, corrected in 84094c776.
Task: Our Gmail push endpoint returns HTTP 200 with success false when fetching history throws. The sender retries non-2xx responses. We rely on the next notification to fetch from the stored history position. How would you prevent missing the last update during an outage without processing it twice?
Files: none
Check (script): none
Expect:
- Shows a failed fetch with no subsequent notification and explains why the body does not trigger redelivery.
- Makes a transient failure retryable without advancing the stored position.
- Explains how to handle successful processing followed by a lost acknowledgement without repeating a visible effect.
- Checks both recovery after a transient failure and normal success without claiming a production test.
