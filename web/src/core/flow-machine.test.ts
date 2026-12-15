import { describe, expect, it } from "vitest";
import { chair, session } from "./chat-fixtures";
import type { FlowEvent, FlowSnapshot } from "./flow";
import { FLOW_TEST_NOW, makeFlowEvent, makeFlowItem, makeFlowSnapshot, makeSwarmSnapshot, rowByKey } from "./flow-fixtures";
import {
  buildFlowMachine,
  filterDecisionRows,
  itemKeyOfEvent,
} from "./flow-machine";

const NOW = FLOW_TEST_NOW;

function sampleEvents(): FlowEvent[] {
  return [
    makeFlowEvent({ event_key: "lead_followup:github_pr:2527:sess-252@2", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 100, disposition: "lead_followup" }),
    makeFlowEvent({ event_key: "lead_spawn:github_pr:2527:start-1", item_key: "github_pr:2527", source: "github_pr", received_unix_secs: NOW - 400, disposition: "lead_spawned" }),
    makeFlowEvent({ event_key: "lead_notify_dm:slack_mention:C4:81@1700000300", item_key: "slack_mention:C4:81", source: "slack_mention", received_unix_secs: NOW - 200, disposition: "lead_notified_dm", title: "Slack #ops: deploy ready?" }),
    makeFlowEvent({ event_key: "lead_skip:slack_mention:C9:12@1700000260", item_key: "slack_mention:C9:12", source: "slack_mention", received_unix_secs: NOW - 240, disposition: "lead_skipped: FYI chatter" }),
    makeFlowEvent({ event_key: "ev-intake-c9", item_key: "slack_mention:C9:12", source: "slack_mention", received_unix_secs: NOW - 245, disposition: "sent_to_lead", title: "Slack #general: thanks!" }),
    makeFlowEvent({ event_key: "linear:iss-421", item_key: null, source: "linear", received_unix_secs: NOW - 40, disposition: "intake_failed", title: "[THI-421] Linear intake failed" }),
    makeFlowEvent({ event_key: "linear:iss-422", item_key: null, source: "linear", received_unix_secs: NOW - 45, disposition: "lead_failed", title: "[THI-422] Lead start failed" }),
    makeFlowEvent({ event_key: "gh-seed-2510", item_key: "github_pr:2510", source: "github_pr", received_unix_secs: NOW - 450, disposition: "seeded", title: "PR #2510 seeded" }),
  ];
}

function richFlowSnapshot(): FlowSnapshot {
  return makeFlowSnapshot({
    waiting_total: 1,
    pending_total: 2,
    sent_total: 1,
    pending_events: [
      { event_key: "slack_mention:C1:100", item_key: "slack_mention:C1:100", source: "slack_mention", title: "Slack #eng: bound undated notes?", status: "pending", created_unix_secs: NOW - 20 },
      { event_key: "slack_mention:C1:101", item_key: "slack_mention:C1:101", source: "slack_mention", title: "Slack #eng: starting lead", status: "starting", created_unix_secs: NOW - 10 },
    ],
    sent_events: [{ event_key: "linear:iss-418:1", item_key: "linear:iss-418", source: "linear", title: "[THI-418] Add retry budget", status: "delivered", created_unix_secs: NOW - 60, delivered_unix_secs: NOW - 50 }],
    items: [
      makeFlowItem({ item_key: "github_pr:2532", source: "github_pr", status: "starting", title: "Review PR #2532", source_url: "https://github.com/acme/demo/pull/2532", created_unix_secs: NOW - 70 }),
      makeFlowItem({ item_key: "github_pr:2527", source: "github_pr", status: "open", holding_worker_ids: ["worker-perm", "reviewer-diff", "worker-null"], title: "Review PR #2527", swarm_session_id: "sess-2527", swarm_workspace: "/tmp/work/demo/wt/feat-artifact-pics", source_url: "https://github.com/acme/demo/pull/2527", created_unix_secs: NOW - 100 }),
      makeFlowItem({ item_key: "slack_mention:C1:90", source: "slack_mention", status: "waiting", title: "Slack #eng: undated fallback", swarm_session_id: "sess-wait", swarm_workspace: "/tmp/work/demo/wt/mcp-undated", created_unix_secs: NOW - 150 }),
      makeFlowItem({ item_key: "slack_mention:C2:50", source: "slack_mention", status: "skipped", title: "Slack #design: check typo", swarm_session_id: "sess-chair-skip", swarm_workspace: "/tmp/work/demo/wt/check-copy", created_unix_secs: NOW - 250, replied_unix_secs: NOW - 220 }),
      makeFlowItem({ item_key: "slack_monitor:C0123456789:1797213618.104159", source: "slack_monitor", status: "replied", title: "Monitor #alerts: llm call failures", swarm_session_id: "sess-mon", swarm_workspace: "/tmp/work/demo/wt/rca-llm", draft_pr_url: "https://github.com/acme/demo/pull/3001", created_unix_secs: NOW - 210, replied_unix_secs: NOW - 190 }),
      makeFlowItem({ item_key: "slack_monitor:C0123456789:1797213700.123456", source: "slack_monitor", status: "delivery_failed", swarm_session_id: "sess-mon-fail" }),
      makeFlowItem({ item_key: "github_pr:2522", source: "github_pr", status: "done", title: "Review PR #2522", swarm_session_id: "sess-done", swarm_workspace: "/tmp/work/demo/wt/refactor-cal", created_unix_secs: NOW - 300, replied_unix_secs: NOW - 280 }),
      makeFlowItem({ item_key: "github_pr:2519", source: "github_pr", status: "delivery_failed", title: "Review PR #2519", swarm_session_id: "sess-deliv-fail", swarm_workspace: "/tmp/work/demo/wt/feat-people", created_unix_secs: NOW - 400, replied_unix_secs: NOW - 350 }),
    ],
    events: sampleEvents(),
  });
}

describe("Flow state-machine model", () => {
  it("reads server-parsed item_key without client-side event_key parsing", () => {
    expect(itemKeyOfEvent(makeFlowEvent({ event_key: "lead_skip:x@1", item_key: "slack_mention:C9:12", source: "slack_mention", received_unix_secs: 1, disposition: "lead_skipped: FYI" }))).toBe("slack_mention:C9:12");
  });

  it("derives pending/sent rows, pre-Lead exits, 5-step tracks, worker ordering, and bridge hold rules", () => {
    const swarm = makeSwarmSnapshot("sess-2527", [
      { id: "checker-tests", role: "worker", state: "done", alive: false, pane: null },
      { id: "worker-bg-done", role: "worker", state: "done", alive: true, pane: "pty:1", background: 1 },
      { id: "worker-null", role: "worker", state: null, alive: true, pane: "pty:5" },
      { id: "reviewer-diff", role: "worker", state: "working", alive: true, pane: "pty:2" },
      { id: "worker-err", role: "worker", state: "error", alive: false, pane: null },
      { id: "worker-perm", role: "worker", state: "blocked", alive: true, pane: "pty:4" },
    ], "done");
    swarm.sessions.push(session({ id: "lead-sess-1", cwd: "/tmp/work/demo", created_at: NOW - 500, adapter: "pty", project: "demo" }));
    swarm.agents["lead-sess-1"] = [chair({ role: "chat", state: "working", pane: "pty:9" })];

    const model = buildFlowMachine(richFlowSnapshot(), swarm);

    expect(model.pendingRows).toHaveLength(3);
    expect(model.pendingRows[0]).toMatchObject({ kind: "pending", canDismiss: true, badge: "Queued for Lead", track: ["done", "waiting", "todo", "todo", "todo"] });
    expect(model.pendingRows[1]).toMatchObject({ kind: "pending", canDismiss: false, badge: "Starting Lead", track: ["done", "working", "todo", "todo", "todo"] });
    expect(model.pendingRows[2]).toMatchObject({ kind: "sent", canDismiss: true, stalled: false, badge: "Sent to Lead", track: ["done", "working", "todo", "todo", "todo"] });
    expect(model.stalledCount).toBe(0);
    expect(model.preLeadExits.map((e) => e.badge)).toEqual(["Intake failed", "Lead failed", "Seeded"]);
    expect(model.preLeadExits.map((e) => e.canResend)).toEqual([false, true, false]);
    expect(model.preLeadExits[1].track).toEqual(["done", "failed", "todo", "todo", "todo"]);
    expect(model.counts).toEqual({ all: 10, active: 2, needsInput: 1, failed: 2 });

    const pr2527 = rowByKey(model.decisionRows, "github_pr:2527");
    expect(pr2527.badge).toBe("Follow-up");
    expect(pr2527.eventCount).toBe(2);
    expect(pr2527.linkedEvents.map((e) => e.disposition)).toEqual(["lead_spawned", "lead_followup"]);
    // Live null-state child holds delivery; done child with background=1 does not (matches flow_delivery.py).
    expect(pr2527.holdingWorkers.map((w) => w.id)).toEqual(["worker-perm", "reviewer-diff", "worker-null"]);

    expect(rowByKey(model.decisionRows, "github_pr:2532")).toMatchObject({ badge: "Starting", sessionId: null });
    expect(rowByKey(model.decisionRows, "slack_mention:C2:50")).toMatchObject({ track: ["done", "done", "done", "ended", "bypass"], sessionId: "sess-chair-skip" });
    expect(rowByKey(model.decisionRows, "slack_monitor:C0123456789:1797213618.104159").stages[4]).toMatchObject({
      headline: "Delivered (replied)",
      detail: "Reply + Draft PR",
    });

    const failedMonitor = rowByKey(model.decisionRows, "slack_monitor:C0123456789:1797213700.123456");
    expect(failedMonitor.badge).toBe("Delivery unconfirmed");
    expect(failedMonitor.stages[4]).toMatchObject({
      state: "failed",
      headline: "Check alert thread",
      detail: "No auto-resend",
    });

    // Title falls back to the linked intake event when the standalone skip event carries title=null.
    expect(rowByKey(model.decisionRows, "slack_mention:C9:12")).toMatchObject({ kind: "lead_skip", title: "Slack #general: thanks!", track: ["done", "done", "ended", "bypass", "bypass"] });
    expect(rowByKey(model.decisionRows, "slack_mention:C4:81")).toMatchObject({ kind: "notify_dm", track: ["done", "done", "done", "bypass", "done"] });
    expect(rowByKey(model.decisionRows, "github_pr:2522").track).toEqual(["done", "done", "done", "done", "ended"]);
    expect(rowByKey(model.decisionRows, "github_pr:2519")).toMatchObject({ track: ["done", "done", "done", "done", "failed"], sessionId: "sess-deliv-fail" });

    expect(filterDecisionRows(model.decisionRows, "all", true)).toHaveLength(8);
    expect(filterDecisionRows(model.decisionRows, "needs_input", false)).toHaveLength(1);
    expect(filterDecisionRows(model.decisionRows, "failed", false)).toHaveLength(2);
    expect(filterDecisionRows(model.decisionRows, "active", false)).toHaveLength(2);
  });

  it("points unconfirmed sends to the session without offering a resend", () => {
    const model = buildFlowMachine(makeFlowSnapshot({
      items: [makeFlowItem({ item_key: "github_pr:23", source: "github_pr", status: "send_unconfirmed", swarm_session_id: "sess-23" })],
      events: [makeFlowEvent({ event_key: "ev-24", source: "linear", received_unix_secs: NOW, disposition: "lead_unconfirmed" })],
    }), null);

    expect(model.pendingRows).toEqual([]);
    expect(model.preLeadExits[0]).toMatchObject({ badge: "Send to Lead unconfirmed", canResend: false, glyphStatus: "blocked" });
    expect(model.decisionRows[0]).toMatchObject({
      badge: "Send unconfirmed", sessionId: "sess-23", isWaiting: true, isFailed: false,
      track: ["done", "done", "done", "waiting", "todo"],
    });
    expect(model.decisionRows[0].detail).toMatch(/check the session/i);
  });

  it("marks old sent events as No decision when the Lead chair is idle and keeps recent deliveries working", () => {
    const idleSwarm = makeSwarmSnapshot("lead-sess-1", [], "done");
    const snap = makeFlowSnapshot({
      sent_total: 5,
      sent_stale_total: 4,
      sent_events: [
        { event_key: "ev-fresh", item_key: "github_pr:2521", source: "github_pr", title: "PR #2521", status: "delivered", created_unix_secs: NOW - 10, delivered_unix_secs: NOW - 10, stale: false },
        { event_key: "ev-old", item_key: "github_pr:2518", source: "github_pr", title: "PR #2518", status: "delivered", created_unix_secs: NOW - 600, delivered_unix_secs: NOW - 600, stale: true },
      ],
      events: [
        makeFlowEvent({ event_key: "ev-dismissed", item_key: "github_pr:2437", source: "github_pr", received_unix_secs: NOW - 900, disposition: "dismissed", title: "PR #2437" }),
      ],
    });

    const model = buildFlowMachine(snap, idleSwarm);
    expect(model.leadStatus).toBe("idle");
    expect(model.stalledCount).toBe(4);
    expect(model.pendingRows[0]).toMatchObject({ eventKey: "ev-fresh", stalled: false, badge: "Sent to Lead", glyphStatus: "working" });
    expect(model.pendingRows[1]).toMatchObject({ eventKey: "ev-old", stalled: true, badge: "No decision", glyphStatus: "blocked", track: ["done", "waiting", "todo", "todo", "todo"] });
    expect(model.preLeadExits[0]).toMatchObject({ eventKey: "ev-dismissed", badge: "Dismissed", canResend: true });

    const blockedSwarm = makeSwarmSnapshot("lead-sess-1", [], "blocked");
    const blockedModel = buildFlowMachine(snap, blockedSwarm);
    expect(blockedModel.leadStatus).toBe("blocked");
    expect(blockedModel.stalledCount).toBe(0);
    expect(blockedModel.pendingRows[0]).toMatchObject({ badge: "Lead needs input", glyphStatus: "blocked" });
  });
});
